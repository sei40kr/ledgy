//! Renders `docs/mcp-tools.md` from the tools' own definitions, and fails when the file is out of date.

use std::collections::BTreeMap;
use std::fmt::Write;

use application::fakes::InMemoryLedger;
use rmcp::model::Tool;
use serde_json::{Map, Value, json};

use super::LedgyServer;
use crate::testing::request;

const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/mcp-tools.md");

const UPDATE_COMMAND: &str = "UPDATE_DOCS=1 cargo test -p mcp-adapter tool_reference";

const INTRODUCTION: &str = "\
Every tool the MCP server at `/mcp` serves, with the arguments it takes. `GLOSSARY.md` defines the domain terms.

A tool answers with JSON text. A business refusal is a tool result flagged `isError`, worded in Japanese. \
So is a missing argument or one of the wrong type, worded in English. An argument whose value cannot be read, \
such as a malformed ID or date, is a JSON-RPC `invalid params` error.
";

/// Every schema keyword the reference renders or leaves out on purpose. Another one fails the
/// test, so that a new constraint cannot go missing from the reference unnoticed.
const KNOWN_KEYWORDS: [&str; 14] = [
    "$defs",
    "$ref",
    "$schema",
    "anyOf",
    "default",
    "description",
    "enum",
    "format",
    "items",
    "maximum",
    "minimum",
    "properties",
    "required",
    "type",
];

type Server = LedgyServer<InMemoryLedger, InMemoryLedger>;

fn sections() -> Vec<(&'static str, Vec<Tool>)> {
    vec![
        ("Tenants", Server::tool_router().list_all()),
        ("Fiscal years", Server::fiscal_year_router().list_all()),
        ("Account titles", Server::account_title_router().list_all()),
        ("Partners", Server::partner_router().list_all()),
        ("Tags", Server::tag_router().list_all()),
        (
            "Supporting documents",
            Server::supporting_document_router().list_all(),
        ),
        ("Transactions", Server::transaction_router().list_all()),
        ("Balances", Server::balance_router().list_all()),
    ]
}

fn render(sections: &[(&str, Vec<Tool>)]) -> String {
    let mut out = format!(
        "<!-- Generated from crates/mcp-adapter. Do not edit; run `{UPDATE_COMMAND}`. -->\n\n# MCP tools\n\n{INTRODUCTION}"
    );
    let mut types = BTreeMap::new();
    for (title, tools) in sections {
        write!(out, "\n## {title}\n").unwrap();
        for tool in tools {
            let description = tool.description.as_deref().expect("a tool is described");
            write!(out, "\n### `{}`\n\n{description}\n\n", tool.name).unwrap();
            out.push_str(&arguments(&tool.input_schema));
            if let Some(definitions) = tool.input_schema.get("$defs") {
                for (name, schema) in definitions.as_object().unwrap() {
                    let earlier = types.insert(type_name(name).to_owned(), schema.clone());
                    assert!(
                        earlier.is_none_or(|earlier| earlier == *schema),
                        "two types are named {name}"
                    );
                }
            }
        }
    }
    out.push_str("\n## Types\n");
    for (name, schema) in &types {
        write!(out, "\n### {name}\n\n").unwrap();
        out.push_str(&arguments(schema.as_object().unwrap()));
    }
    out
}

fn arguments(schema: &Map<String, Value>) -> String {
    check_keywords(schema);
    let properties = schema["properties"].as_object().unwrap();
    if properties.is_empty() {
        return "Takes no arguments.\n".to_owned();
    }
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|name| name.as_str().unwrap())
        .collect();
    // Whether `properties` keeps the declared order depends on the serde_json features the build unifies.
    let mut optional: Vec<&str> = properties
        .keys()
        .map(String::as_str)
        .filter(|name| !required.contains(name))
        .collect();
    optional.sort_unstable();

    let mut out = "| Argument | Type | Required | Description |\n|---|---|---|---|\n".to_owned();
    let rows = required
        .iter()
        .map(|name| (name, "yes"))
        .chain(optional.iter().map(|name| (name, "no")));
    for (name, required) in rows {
        let property = properties[*name].as_object().unwrap();
        let description = property
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{name} is not described"));
        writeln!(
            out,
            "| `{name}` | {} | {required} | {} |",
            type_of(property),
            description.replace('\n', " ").replace('|', "\\|")
        )
        .unwrap();
    }
    out
}

fn type_of(schema: &Map<String, Value>) -> String {
    check_keywords(schema);
    if let Some(reference) = schema.get("$ref") {
        let name = type_name(reference.as_str().unwrap().rsplit('/').next().unwrap());
        return format!("[{name}](#{})", name.to_lowercase());
    }
    if let Some(choices) = schema.get("anyOf") {
        return type_of(
            not_null(choices, &json!({ "type": "null" }))
                .as_object()
                .unwrap(),
        );
    }
    if let Some(choices) = schema.get("enum") {
        let choices: Vec<String> = choices
            .as_array()
            .unwrap()
            .iter()
            .map(|choice| format!("`{}`", choice.as_str().unwrap()))
            .collect();
        return choices.join(", ");
    }
    let name = match &schema["type"] {
        Value::String(name) => name,
        names => not_null(names, &json!("null")).as_str().unwrap(),
    };
    match name {
        "array" => format!("array of {}", type_of(schema["items"].as_object().unwrap())),
        "integer" => match (schema.get("minimum"), schema.get("maximum")) {
            (Some(minimum), Some(maximum)) => format!("integer from {minimum} to {maximum}"),
            (Some(minimum), None) => format!("integer, at least {minimum}"),
            (None, Some(maximum)) => format!("integer, at most {maximum}"),
            (None, None) => "integer".to_owned(),
        },
        "string" => "string".to_owned(),
        other => panic!("the reference cannot render the type {other}"),
    }
}

/// The one choice besides `null`, which only says that the argument is optional.
fn not_null<'a>(choices: &'a Value, null: &Value) -> &'a Value {
    let choices: Vec<&Value> = choices
        .as_array()
        .unwrap()
        .iter()
        .filter(|choice| *choice != null)
        .collect();
    match choices[..] {
        [choice] => choice,
        _ => panic!("the reference cannot render a choice of {choices:?}"),
    }
}

fn type_name(definition: &str) -> &str {
    definition.strip_suffix("Params").unwrap_or(definition)
}

fn check_keywords(schema: &Map<String, Value>) {
    for keyword in schema.keys() {
        assert!(
            KNOWN_KEYWORDS.contains(&keyword.as_str()),
            "the reference does not render the schema keyword {keyword}"
        );
    }
}

#[test]
fn matches_the_tools() {
    let rendered = render(&sections());
    if std::env::var_os("UPDATE_DOCS").is_some() {
        std::fs::write(PATH, &rendered).unwrap();
        return;
    }
    let written = std::fs::read_to_string(PATH).unwrap_or_default();
    assert!(
        written == rendered,
        "docs/mcp-tools.md is out of date; run `{UPDATE_COMMAND}`"
    );
}

#[tokio::test]
async fn covers_every_tool_the_server_lists() {
    let response = request(&InMemoryLedger::default(), "tools/list", json!({})).await;
    let mut served: Vec<&str> = response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    served.sort_unstable();

    let sections = sections();
    let mut covered: Vec<&str> = sections
        .iter()
        .flat_map(|(_, tools)| tools)
        .map(|tool| tool.name.as_ref())
        .collect();
    covered.sort_unstable();

    assert_eq!(covered, served);
}
