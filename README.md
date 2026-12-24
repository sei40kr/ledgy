# Ledgy

Double-entry bookkeeping for Japanese sole proprietors, served as MCP tools.

Ledgy is a Rust Cargo workspace. A Lambda function behind API Gateway serves the usecases as MCP tools, DynamoDB holds the books, S3 holds supporting document files, and a Cognito User Pool handles OAuth.

## Set up

Ledgy uses a Nix dev shell for its toolchain.

1. Install Nix with flakes enabled.
2. Enter the dev shell with `nix develop`, or run `direnv allow` once to enter it on `cd`.
3. Build and test the workspace with `cargo test --workspace`.

## Read next

- `CLAUDE.md`: the crate layers, the commands, and the invariants every change keeps.
- `GLOSSARY.md`: the domain terms.
- `docs/mcp-tools.md`: the MCP tools and their arguments, generated from the code.
- `docs/adr/`: the architecture decisions.
