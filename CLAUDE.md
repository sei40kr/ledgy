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
2. **Nothing is ever hard-deleted.** Deleting a transaction, a supporting document, a tenant's own account title, a partner, a tag, or a fixed asset is a soft delete recorded as data.
3. **A user transaction's content lives in its revisions.** Revisions are append-only and each records the full content of one version. The transaction item links to the current revision and carries a copy of its content.
4. **Every write to a transaction is one `TransactWriteItems` call in `aws-adapter`.** It appends the revision, updates the transaction item, applies the delta to the monthly summaries, counts the references of the own account titles, partners, tags, and supporting documents the transaction starts or stops naming, and checks that the fiscal years of its dates are unchanged since they were read open. A monthly summary is one item per tenant and month holding every account title's debit and credit totals; a change of date touches the old month and the new month. A write that would need more than the 100 actions `TransactWriteItems` allows is refused.
5. **Transaction writes are idempotent.** The client chooses the transaction ID, and creation is a conditional put on `attribute_not_exists`. Recording an ID that exists returns the stored transaction if its first revision has the same content and was recorded by the same user, and is refused otherwise. An update or a delete names the revision it was based on, and it fails if that revision is no longer current. Recording an ID that a system transaction has is refused, whatever its content.
6. **A transaction is lines whose debits and credits balance.** A line is a debit side, a credit side, or both, plus one memo; a side names an account title and a positive amount. A transaction whose debits and credits differ is refused, never saved. There are no drafts: every saved transaction counts toward the summaries, the ledgers, and the trial balance at once.
7. **Partners and tags belong to the transaction, not to a line.** A transaction names any number of partners and tags, including none.
8. **A supporting document is one file that evidences any number of transactions.** Which supporting documents a transaction references is revision content. The S3 object is written once and never overwritten or deleted. A supporting document cannot be soft-deleted while a live transaction references it. Files arrive through a presigned upload URL that signs the file's size and content type and creates the object only if none exists, and a file becomes a supporting document only when the client registers it after the stored object matches what the upload asked for.
9. **A tax category holds only its nature and rate** (`taxable10`, `taxable8`, `nonTaxable`, `taxExempt`, `outOfScope`). Whether it is a sale or a purchase follows from the account title's category. Each category limits the tax categories it may carry: 免税 on revenue only, and nothing but 対象外 on liabilities and equity. Every side carries a tax category, and every asset, revenue, and expense account title has a default one; 対象外 means none. A side names its account title by an ID that carries the category, so the types make a forbidden pair of category and tax category unrepresentable. The only refusal is the parse of the raw tax category a client sends, and a side the client gives none takes its account title's default.
10. **Every account title names the 青色申告決算書 (一般用) line it is reported on**, always one its category allows.
11. **Opening balances are always derived** from the monthly summaries of every earlier fiscal year and never stored. Correcting an earlier fiscal year changes every later year's opening balances.
12. **Closing a fiscal year freezes its transactions.** Any member may close or reopen a fiscal year, and every closing and reopening is recorded. A fiscal year is never deleted, so its constructor refuses a year outside 1950 to 2100. A fiscal year holds two settings, which its closing freezes too: its consumption tax method (`exempt`, `general`, `simplified`, `twoTenthsSpecial`), from which Ledgy does not compute the tax due, and its household apportionments (20).
13. **IAM isolates tenants.** A tenant is a Cognito group named by its tenant ID, a UUID spelled lowercase and hyphenated, and membership is managed in the AWS console. Every member of a tenant has the same rights, and one user may belong to several tenants, so every tool takes a tenant ID. The inbound adapter builds a principal from the access token's `sub` and `cognito:groups` claims and ignores a group whose name is not a tenant ID, such as an admin group. The group's description is the tenant's name, which `aws-adapter` reads with Cognito `GetGroup` under the Lambda's own credentials, since it reads no books. Every usecase takes that principal and refuses a tenant the principal is not a member of; this check is the only thing that keeps a user out of another tenant's books, so it lives in `application`, where no adapter can skip it. `aws-adapter` then calls STS `AssumeRole` with a `tenant_id` session tag, and every DynamoDB access for the request uses those credentials, which `dynamodb:LeadingKeys` limits to that tenant's partition key. Every tenant-owned item therefore has the tenant ID as its partition key.
14. **The standard account titles live in code, and every tenant shares them.** They are never stored, renamed, or deleted. A tenant's own account titles are stored in its books beside them. The standard list only grows: an entry is never removed, and its ID, category, and line never change.
15. **A tenant's own account titles, partners, and tags have unique names and change only while unused.** The server issues their IDs as UUID v4s, prefixed `<category>_` on an account title. A name is unique among the tenant's items of the same kind that are not deleted, and an account title's also differs from every standard one. One is renamed or soft-deleted only while no live transaction's current revision references it, and `aws-adapter` enforces both rules with conditions in the same `TransactWriteItems`, so a concurrent write cannot slip past them.
16. **Development and tests never reach a real AWS account.**
17. **No user updates or deletes a system transaction**, one Ledgy made on its own, not even its partners, tags, or supporting documents. It is a type of its own with no revisions and no recorder: a write replaces its content, and deleting it is a soft delete, after which it reads as absent until it is written again. A usecase names it by its fiscal year and its source, such as the household apportionment or the depreciation, and a source has at most one in a fiscal year. A usecase sets the content that source should have in that year, or none, without knowing whether it has a transaction already. Only `aws-adapter` knows: it derives the ID from the tenant, fiscal year, and source, a derivation that never changes, reads what is stored, writes the difference only if the stored item is unchanged since, and starts over otherwise. Every other invariant of a transaction holds for it. Usecases write one through `application::system_transaction`, which no adapter can reach and which never touches a user transaction, except two that other writes carry: the depreciation (18) and that of the household apportionments (20). The types mirror this: a `Transaction` is a `UserTransaction`, live or deleted, or a `SystemTransaction`.
18. **Depreciation is computed from the fixed asset register alone and booked as one system transaction per fiscal year** (ADR 0005). The computation is never stored. Registering, correcting, or deleting an asset carries the new entry of every open fiscal year it changes in the same `TransactWriteItems`, and creating a fiscal year carries its entry the same way, so the register and the books never disagree. The asset's kind, never its account title, decides whether 定率法 is allowed and whether 1 yen is left, and the acquisition day decides which rules and rates apply. Disposing of an asset records the day, and only an asset registered by mistake is soft-deleted. A register write that would change a closed fiscal year's 減価償却費の計算 is refused, and every write, a booking or the creation of a fiscal year included, conditions on the register's version and moves it on, so writes never interleave and the 少額減価償却資産 cap of 3,000,000 yen a year holds.
19. **A write lands only while what it was computed from is as it was read.** A fiscal year, a system transaction, a monthly summary, and the fixed asset register each hold the concurrency version they were read at (`domain::concurrency::Versioned`), and a change to one keeps it. A write takes the models it was computed from, conditions on their versions in the same `TransactWriteItems`, and moves those it writes on to the next. A user transaction's version is its current revision. Something stored before it had a version gets one with its next write.
20. **The household part of an expense is always booked** (ADR 0006). A household apportionment is the business share of one expense account title in a fiscal year, and a year has at most one for each. One system transaction dated the year's last day moves the household part of every such expense's balance to 事業主貸. Setting a business share, or writing a transaction of an expense the year splits, carries that system transaction in the same `TransactWriteItems`, conditioned on all twelve monthly summaries, and the usecase reads again and retries when another write lands first. An expense on the 減価償却費 line cannot be split, since each fixed asset has a business share of its own.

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
