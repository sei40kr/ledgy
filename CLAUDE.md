# Ledgy development conventions

A double-entry bookkeeping service for Japanese sole proprietors.
Ledgy is headless. It is a Rust Cargo workspace that serves its usecases as MCP tools from a Lambda function behind API Gateway, with DynamoDB for the books, S3 for supporting document files, and a Cognito User Pool as the OAuth authorization server. A screen is planned as another inbound adapter over the same usecases.

`GLOSSARY.md` defines the domain terms; use them, and add a term there when one is settled. `docs/adr/` records the decisions behind the architecture.

## Commands

Run every command inside `nix develop`, which provides the Rust toolchain.

| Command | What it does |
|---|---|
| `cargo build --workspace` | Builds every crate |
| `cargo test --workspace` | Runs every test |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints every crate, including the ban on floating-point arithmetic |
| `cargo fmt --all` | Formats the Rust code; `nix fmt` formats Rust and Nix together |
| `cargo lambda build --release --x86-64 --output-format zip -p mcp-app-aws-lambda` | Builds the Lambda zip. The function is x86_64 because the Nix toolchain has no aarch64 standard library. |
| `cd infra/terraform/environments/<env> && terraform apply` | Deploys the `dev` or `prd` stack to `ap-northeast-1`. Both call the module `infra/terraform/modules/ledgy`, which names every resource `ledgy-<env>`. Each environment's state is local to its directory and gitignored. |
| `infra/terraform/check-tenant-isolation.sh [<env>]` | Evaluates the tenant role's policy in `dev` (the default) or `prd` with the IAM policy simulator: own tenant allowed, other tenants and deletes denied |

## Architecture (Clean Architecture)

Dependencies flow inward: adapters → `application` → `domain`, and nowhere else. Each layer is its own crate under `crates/`, and a crate can only use what its `Cargo.toml` declares, so an import against the flow fails to compile. Never add a dependency that points outward.

| Crate | Layer | May depend on |
|---|---|---|
| `domain` | Models and pure calculations over them | Nothing in the workspace |
| `application` | Usecases and the port traits they use | `domain` |
| `aws-adapter` | Outbound: the ports on DynamoDB, supporting document files and presigned upload URLs on S3, and tenant names on Cognito | `application`, `domain` |
| `mcp-adapter` | Inbound: the controller that serves the usecases as MCP tools | `application`, `domain` |
| `mcp-app-aws-lambda` | Composition root: builds the adapters, wires them together, and starts the Lambda runtime. It handles no request itself. | Every crate |

- `domain` does no I/O, has no async code, and depends on no AWS, MCP, or runtime crate. Domain services are pure calculations over models. If a function needs a repository it is a usecase, otherwise it belongs in the domain. Every ID is a newtype; construct it once where a value enters the system.
- `application` holds one module per usecase and the port traits. A usecase orchestrates repositories through ports and never names an AWS type.
- An inbound adapter is a controller. It only parses its input, builds the caller's principal from the authenticated token, calls usecases, and renders their results and errors. **Never put business logic, such as balance arithmetic, aggregation, or validation, in an adapter.** Normalizing what the client sent, such as trimming search words, is adapter work.
- An outbound adapter implements ports and confines transaction control and DynamoDB item layout.

## Invariants (a violation is always rejected in review)

1. **Amounts are integer yen only.** Money is a monetary-amount value type whose constructor accepts only a safe integer. The workspace denies `clippy::float_arithmetic`.
2. **Nothing is ever hard-deleted.** Deleting a transaction, a supporting document, a tenant's own account title, a partner, or a tag is a soft delete recorded as data.
3. **A transaction's content lives in its revisions.** Revisions are append-only and each records the full content of one version. The transaction item links to the current revision and carries a copy of its content.
4. **Every write to a transaction is one `TransactWriteItems` call in `aws-adapter`.** It appends the revision, updates the transaction item, applies the delta to the monthly summaries, counts the references of the own account titles, partners, tags, and supporting documents the transaction starts or stops naming, and checks that the fiscal years of its dates are unchanged since they were read open. A monthly summary is one item per tenant and month holding every account title's debit and credit totals; a change of date touches the old month and the new month. A write that would need more than the 100 actions `TransactWriteItems` allows is refused.
5. **Transaction writes are idempotent.** The client chooses the transaction ID, except a household transfer's (invariant 17), and creation is a conditional put on `attribute_not_exists`. Recording an ID that exists returns the stored transaction if its first revision has the same content and was recorded by the same user, and is refused otherwise. An update or a delete names the revision it was based on, and it fails if that revision is no longer current.
6. **A transaction is lines whose debits and credits balance.** A line is a debit side, a credit side, or both, plus one memo; a side names an account title and a positive amount. A transaction whose debits and credits differ is refused, never saved. There are no drafts: every saved transaction counts toward the summaries, the ledgers, and the trial balance at once.
7. **Partners and tags belong to the transaction, not to a line.** A transaction names any number of partners and tags, including none.
8. **A supporting document is one file that evidences any number of transactions.** Which supporting documents a transaction references is revision content. The S3 object is written once and never overwritten or deleted. A supporting document cannot be soft-deleted while a live transaction references it. Files arrive through a presigned upload URL that signs the file's size and content type and creates the object only if none exists, and a file becomes a supporting document only when the client registers it after the stored object matches what the upload asked for.
9. **A tax category holds only its nature and rate** (`taxable10`, `taxable8`, `nonTaxable`, `taxExempt`, `outOfScope`). Whether it is a sale or a purchase follows from the account title's category. Each category limits the tax categories it may carry: 免税 on revenue only, and nothing but 対象外 on liabilities and equity. Every side carries a tax category, and every asset, revenue, and expense account title has a default one; 対象外 means none. A side names its account title by an ID that carries the category, so the types make a forbidden pair of category and tax category unrepresentable. The only refusal is the parse of the raw tax category a client sends, and a side the client gives none takes its account title's default.
10. **Every account title names the 青色申告決算書 (一般用) line it is reported on**, always one its category allows.
11. **Opening balances are always derived** from the monthly summaries of every earlier fiscal year and never stored. Correcting an earlier fiscal year changes every later year's opening balances.
12. **Closing a fiscal year freezes its transactions.** Any member may close or reopen a fiscal year, and every closing and reopening is recorded. A fiscal year records its consumption tax method (`exempt`, `general`, `simplified`, `twoTenthsSpecial`); Ledgy does not compute the tax due. The server issues a fiscal year's ID as a UUID v4, and the year holds a period: whole calendar months, from the first day of a month to the last day of a month at most twelve months later. A period never changes, and creating a fiscal year whose period overlaps another of the tenant's is refused by a claim item per month in the same `TransactWriteItems` that creates the year (ADR 0005). A transaction's date belongs to the fiscal year whose period contains it, and a date in no period is refused.
13. **IAM isolates tenants.** A tenant is a Cognito group named by its tenant ID, a UUID spelled lowercase and hyphenated, and membership is managed in the AWS console. Every member of a tenant has the same rights, and one user may belong to several tenants, so every tool takes a tenant ID. The inbound adapter builds a principal from the access token's `sub` and `cognito:groups` claims and ignores a group whose name is not a tenant ID, such as an admin group. The group's description is the tenant's name, which `aws-adapter` reads with Cognito `GetGroup` under the Lambda's own credentials, since it reads no books. Every usecase takes that principal and refuses a tenant the principal is not a member of; this check is the only thing that keeps a user out of another tenant's books, so it lives in `application`, where no adapter can skip it. `aws-adapter` then calls STS `AssumeRole` with a `tenant_id` session tag, and every DynamoDB access for the request uses those credentials, which `dynamodb:LeadingKeys` limits to that tenant's partition key. Every tenant-owned item therefore has the tenant ID as its partition key.
14. **The standard account titles live in code, and every tenant shares them.** They are never stored, renamed, or deleted. A tenant's own account titles are stored in its books beside them. The standard list only grows: an entry is never removed, and its ID, category, and line never change.
15. **A tenant's own account titles, partners, and tags have unique names and change only while unused.** The server issues their IDs as UUID v4s, prefixed `<category>_` on an account title. A name is unique among the tenant's items of the same kind that are not deleted, and an account title's also differs from every standard one. One is renamed or soft-deleted only while no live transaction's current revision references it, and `aws-adapter` enforces both rules with conditions in the same `TransactWriteItems`, so a concurrent write cannot slip past them.
16. **Development and tests never reach a real AWS account.**
17. **家事按分 is one household transfer per fiscal year, and only the apportionment writes it.** A member sets an expense account title's business share for an open fiscal year, an integer percent from 0 to 100, each share its own item written with a condition check of the year; an expense with none is wholly business. The transfer, dated the period's last day, debits 事業主貸 and credits each expense by its year's balance without the transfer, less floor(balance × share / 100). Its origin is `householdApportionment`, a member's transaction's is `manual` (absent in storage), and `update_transaction` and `delete_transaction` refuse any transaction that is not manual. Its ID is a UUID v5 of the fiscal year ID and a generation; rerunning revises it, writes nothing when it matches, or soft-deletes it when nothing is left, and the next transfer takes the next generation (ADR 0006). Recorded transactions never change for it.
18. **減価償却 is computed from the fixed asset register alone and booked as one depreciation entry per fiscal year.** The register holds each asset's name, its asset account title on the `depreciation` line, acquisition and in-service days, cost in integer yen, method (`straightLine` or `decliningBalance` with a useful life of 2 to 50 years, `lumpSum`, or `smallAmount`), business share, and disposal day. Disposing of an asset records the day, and only an asset registered by mistake is soft-deleted. `domain` computes depreciation by calendar year: the full-year amount × the months in service / 12, a partial month counting whole and a fiscal year booking only the months of its period, every yen fraction rounded up, 1 yen left under 定額法 and 定率法, and the business part rounded up. The rate tables live in code with integer rates. A register write is refused if it would change what any closed fiscal year's 減価償却費の計算 shows, and every write conditions on the register's version item, so writes never interleave and the 少額減価償却資産 cap of 3,000,000 yen per calendar year holds (ADR 0007). The entry, origin `depreciation`, dated the period's last day, debits 減価償却費 by the business parts and 事業主貸 by the rest and credits each asset's account title by its whole depreciation; it is found, revised, and deleted like the household transfer of invariant 17. A disposal's own booking, such as a sale or the loss of the remaining book value, is a manual transaction.

## MCP

- The MCP server speaks stateless Streamable HTTP and answers each request with JSON. It keeps no session and sends no server-initiated messages.
- Claude.ai and Claude Desktop connect through one pre-registered Cognito app client with OAuth.

## Testing conventions

- `domain` and `application` are covered by unit tests, with in-memory fakes for the ports.
- Cover the invariants that guard the books most: a request cannot touch another tenant, history cannot be rewritten, nothing can be hard-deleted, and an unbalanced transaction cannot be saved.

## Miscellaneous

- **Code comments, doc comments, test names, and documentation are written in English. Everything a user reads is Japanese**, including error messages and the standard chart of accounts.
- **Display text never lives in `domain` or `application`.** Every refusal is its own error type, declared beside the rule or usecase it belongs to and carrying only the facts of the violation. Each inbound adapter words those errors in Japanese.
- Commit one feature at a time: implement, get the tests green, then commit.
