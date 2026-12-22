use application::add_account_title::{self, AccountTitleError, AddAccountTitleError};
use application::change_account_title::{self, ChangeAccountTitleError};
use application::list_account_titles::{self, ListAccountTitlesError};
use application::ports::{Ledger, TenantDirectory};
use domain::account_title::{
    AccountTitle, AssetLine, Category, EquityLine, ExpenseLine, LiabilityLine, RevenueLine,
    TaxCategory,
};
use domain::ids::{AccountTitleId, AccountTitleIdSuffix};
use domain::name::Name;
use http::request::Parts;
use rmcp::{
    ErrorData,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::CallToolResult,
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    LedgyServer, TenantParams, answer, conflict, name, new_id, not_a_member, one_of, principal,
    read_failure, refused, tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AddAccountTitleParams {
    /// The tenant (set of books) to add the account title to.
    tenant_id: String,
    /// The name, which no standard account title and no other account title of the tenant has.
    name: String,
    /// What the account title records.
    #[schemars(extend("enum" = Category::SPELLINGS))]
    category: String,
    #[schemars(extend("description" = line_description()))]
    line: String,
    /// The tax category a side booked to the account title takes when given none. An asset, a
    /// revenue, or an expense must name one, and only a revenue may take taxExempt. A liability or
    /// equity takes none.
    #[schemars(extend("enum" = TaxCategory::SPELLINGS))]
    default_tax_category: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RenameAccountTitleParams {
    /// The tenant (set of books) the account title belongs to.
    tenant_id: String,
    /// The ID of one of the tenant's own account titles.
    account_title_id: String,
    /// The new name, which no standard account title and no other account title of the tenant has.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AccountTitleParams {
    /// The tenant (set of books) the account title belongs to.
    tenant_id: String,
    /// The ID of one of the tenant's own account titles.
    account_title_id: String,
}

#[tool_router(router = account_title_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "List the account titles a tenant books to: the standard ones every tenant shares, in chart order, then the tenant's own."
    )]
    async fn list_account_titles(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<TenantParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let result =
            list_account_titles::list_account_titles(&*self.ledger, &principal, &tenant_id).await;
        match result {
            Ok(chart) => {
                let standard = chart.standard.iter().map(|t| account_title(t, true));
                let own = chart.own.iter().map(|t| account_title(t, false));
                answer(json!({ "accountTitles": standard.chain(own).collect::<Vec<_>>() }))
            }
            Err(ListAccountTitlesError::NotAMember(error)) => not_a_member(error),
            Err(ListAccountTitlesError::Storage(error)) => {
                read_failure("list_account_titles", error)
            }
        }
    }

    #[tool(
        description = "Add an account title of the tenant's own, with the 青色申告決算書 line it is reported on and its default tax category. The server issues its ID."
    )]
    async fn add_account_title(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<AddAccountTitleParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let category = Category::from_spelling(&params.category).ok_or_else(|| {
            ErrorData::invalid_params(
                format!(
                    "勘定科目の区分に「{}」は指定できません。{}",
                    params.category,
                    one_of(Category::SPELLINGS)
                ),
                None,
            )
        })?;
        let default_tax_category = params
            .default_tax_category
            .as_deref()
            .map(tax_category)
            .transpose()?;
        let name = match name(&params.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let suffix = AccountTitleIdSuffix::new(new_id()).expect("a UUID is not empty");
        let result = add_account_title::add_account_title(
            &*self.ledger,
            &principal,
            &tenant_id,
            AccountTitleId::new(category, suffix),
            name,
            &params.line,
            default_tax_category,
        )
        .await;
        match result {
            Ok(added) => answer(account_title(&added, false)),
            Err(AddAccountTitleError::NotAMember(error)) => not_a_member(error),
            Err(AddAccountTitleError::Invalid(AccountTitleError::LineNotAllowed(error))) => {
                refused(format!(
                    "{}の勘定科目に決算書の行「{}」は指定できません。{}",
                    category_name(error.category),
                    error.line,
                    one_of(lines(error.category))
                ))
            }
            Err(AddAccountTitleError::Invalid(
                AccountTitleError::DefaultTaxCategoryNotAllowed(error),
            )) => refused(format!(
                "{}の勘定科目に既定の消費税区分「{}」は指定できません。",
                category_name(error.category),
                error.tax_category.spelling()
            )),
            Err(AddAccountTitleError::Invalid(AccountTitleError::DefaultTaxCategoryMissing(
                error,
            ))) => refused(format!(
                "{}の勘定科目には既定の消費税区分 (defaultTaxCategory) を指定してください。",
                category_name(error.category)
            )),
            Err(AddAccountTitleError::NameTaken(error)) => refused(name_taken(&error.name)),
            Err(AddAccountTitleError::Storage(error)) => write_failure("add_account_title", error),
        }
    }

    #[tool(
        description = "Rename one of the tenant's own account titles. A standard account title, or one a transaction uses, cannot be renamed."
    )]
    async fn rename_account_title(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<RenameAccountTitleParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = account_title_id(&params.account_title_id)?;
        let name = match name(&params.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let result = change_account_title::rename_account_title(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            name,
        )
        .await;
        changed(
            "rename_account_title",
            result,
            |renamed| account_title(&renamed, false),
            |error| name_taken(&error.name),
        )
    }

    #[tool(
        description = "Delete one of the tenant's own account titles. A standard account title, or one a transaction uses, cannot be deleted."
    )]
    async fn delete_account_title(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<AccountTitleParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = account_title_id(&params.account_title_id)?;
        let result =
            change_account_title::delete_account_title(&*self.ledger, &principal, &tenant_id, id)
                .await;
        changed(
            "delete_account_title",
            result,
            |deleted| json!({ "id": deleted.id().to_string(), "deleted": true }),
            |never| match never {},
        )
    }
}

pub(super) fn tax_category(spelling: &str) -> Result<TaxCategory, ErrorData> {
    TaxCategory::from_spelling(spelling).ok_or_else(|| {
        ErrorData::invalid_params(
            format!(
                "消費税区分に「{spelling}」は指定できません。{}",
                one_of(TaxCategory::SPELLINGS)
            ),
            None,
        )
    })
}

pub(super) fn account_title_id(id: &str) -> Result<AccountTitleId, ErrorData> {
    id.parse().map_err(|_| {
        ErrorData::invalid_params(
            format!("勘定科目ID「{id}」の形式が正しくありません。"),
            None,
        )
    })
}

/// The changed account title rendered by `done`, or the refusal of the
/// change worded by `refusal`.
fn changed<E>(
    tool: &str,
    result: Result<AccountTitle, ChangeAccountTitleError<E>>,
    done: impl FnOnce(AccountTitle) -> Value,
    refusal: impl FnOnce(E) -> String,
) -> Result<CallToolResult, ErrorData> {
    match result {
        Ok(account_title) => answer(done(account_title)),
        Err(ChangeAccountTitleError::NotAMember(error)) => not_a_member(error),
        Err(ChangeAccountTitleError::Standard(error)) => refused(format!(
            "勘定科目「{}」は標準の勘定科目のため、名前の変更も削除もできません。",
            error.id
        )),
        Err(ChangeAccountTitleError::NotFound(error)) => {
            refused(format!("勘定科目「{}」はありません。", error.id))
        }
        Err(ChangeAccountTitleError::InUse(error)) => refused(format!(
            "勘定科目「{}」は取引で使われているため、名前の変更も削除もできません。",
            error.id
        )),
        Err(ChangeAccountTitleError::Refused(error)) => refused(refusal(error)),
        Err(ChangeAccountTitleError::Conflict(_)) => conflict(),
        Err(ChangeAccountTitleError::Storage(error)) => write_failure(tool, error),
    }
}

fn name_taken(name: &Name) -> String {
    format!("勘定科目「{}」はすでにあります。", name.as_str())
}

fn account_title(account_title: &AccountTitle, standard: bool) -> Value {
    let mut result = json!({
        "id": account_title.id().to_string(),
        "name": account_title.name(),
        "category": account_title.category().spelling(),
        "line": account_title.line().spelling(),
        "standard": standard,
    });
    if let Some(tax_category) = account_title.default_tax_category() {
        result["defaultTaxCategory"] = json!(tax_category.spelling());
    }
    result
}

fn category_name(category: Category) -> &'static str {
    match category {
        Category::Asset => "資産",
        Category::Liability => "負債",
        Category::Equity => "資本",
        Category::Revenue => "収益",
        Category::Expense => "費用",
    }
}

/// The spellings of the lines `category` reports on.
fn lines(category: Category) -> &'static [&'static str] {
    match category {
        Category::Asset => AssetLine::SPELLINGS,
        Category::Liability => LiabilityLine::SPELLINGS,
        Category::Equity => EquityLine::SPELLINGS,
        Category::Revenue => RevenueLine::SPELLINGS,
        Category::Expense => ExpenseLine::SPELLINGS,
    }
}

fn line_description() -> String {
    let lines: Vec<String> = Category::ALL
        .iter()
        .map(|&category| {
            format!(
                "{} takes {}",
                category.spelling(),
                lines(category).join(", ")
            )
        })
        .collect();
    format!(
        "The line of the 青色申告決算書 (一般用) the account title is reported on, one its category allows: {}.",
        lines.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use domain::ids::TenantId;

    use crate::testing::{INVALID_PARAMS, TENANT_A, answer, call, error, refusal};

    use super::*;

    fn add(name: &str, category: &str, line: &str, default_tax_category: Option<&str>) -> Value {
        json!({
            "tenantId": TENANT_A,
            "name": name,
            "category": category,
            "line": line,
            "defaultTaxCategory": default_tax_category,
        })
    }

    /// Adds expense account title 書籍代 and returns its ID.
    async fn add_books(ledger: &InMemoryLedger) -> String {
        let added = call(
            ledger,
            "add_account_title",
            add("書籍代", "expense", "otherExpenses", Some("taxable8")),
        )
        .await;
        answer(&added)["id"].as_str().unwrap().to_owned()
    }

    async fn listed(ledger: &InMemoryLedger) -> Vec<Value> {
        let response = call(
            ledger,
            "list_account_titles",
            json!({ "tenantId": TENANT_A }),
        )
        .await;
        answer(&response)["accountTitles"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn adds_an_account_title_under_a_new_id_and_lists_it_after_the_standard_ones() {
        let ledger = InMemoryLedger::default();

        let response = call(
            &ledger,
            "add_account_title",
            add(
                " 書籍代\u{3000}",
                "expense",
                "otherExpenses",
                Some("taxable8"),
            ),
        )
        .await;

        let added = answer(&response);
        let id = added["id"].as_str().unwrap();
        let uuid = id.strip_prefix("expense_").unwrap();
        assert_eq!(uuid::Uuid::parse_str(uuid).unwrap().get_version_num(), 4);
        assert_eq!(uuid, uuid.to_lowercase());
        assert_eq!(
            added,
            json!({
                "id": id,
                "name": "書籍代",
                "category": "expense",
                "line": "otherExpenses",
                "defaultTaxCategory": "taxable8",
                "standard": false,
            })
        );
        let listed = listed(&ledger).await;
        assert_eq!(
            listed[0],
            json!({
                "id": "asset_cash",
                "name": "現金",
                "category": "asset",
                "line": "balanceSheet",
                "defaultTaxCategory": "outOfScope",
                "standard": true,
            })
        );
        assert_eq!(listed.last(), Some(&added));
        assert_eq!(listed.len(), 57);
    }

    #[tokio::test]
    async fn refuses_what_the_category_does_not_allow_and_a_taken_or_blank_name() {
        let ledger = InMemoryLedger::default();

        let line = call(
            &ledger,
            "add_account_title",
            add("預け金", "asset", "sales", Some("outOfScope")),
        )
        .await;
        let tax = call(
            &ledger,
            "add_account_title",
            add("短期借入金", "liability", "balanceSheet", Some("taxable10")),
        )
        .await;
        let missing = call(
            &ledger,
            "add_account_title",
            add("受取利息", "revenue", "miscIncome", None),
        )
        .await;
        let taken = call(
            &ledger,
            "add_account_title",
            add("現金", "asset", "balanceSheet", Some("outOfScope")),
        )
        .await;
        let blank = call(
            &ledger,
            "add_account_title",
            add("\u{3000}", "asset", "balanceSheet", Some("outOfScope")),
        )
        .await;

        assert_eq!(
            refusal(&line),
            "資産の勘定科目に決算書の行「sales」は指定できません。depreciation、balanceSheet、ownerDrawings のいずれかを指定してください。"
        );
        assert_eq!(
            refusal(&tax),
            "負債の勘定科目に既定の消費税区分「taxable10」は指定できません。"
        );
        assert_eq!(
            refusal(&missing),
            "収益の勘定科目には既定の消費税区分 (defaultTaxCategory) を指定してください。"
        );
        assert_eq!(refusal(&taken), "勘定科目「現金」はすでにあります。");
        assert_eq!(refusal(&blank), "名前を入力してください。");
    }

    #[tokio::test]
    async fn refuses_an_unknown_category_and_a_malformed_id_as_invalid_params() {
        let ledger = InMemoryLedger::default();

        let category = call(
            &ledger,
            "add_account_title",
            add("預け金", "assets", "balanceSheet", None),
        )
        .await;
        let id = call(
            &ledger,
            "delete_account_title",
            json!({ "tenantId": TENANT_A, "accountTitleId": "cash" }),
        )
        .await;

        assert_eq!(
            error(&category),
            (
                INVALID_PARAMS,
                "勘定科目の区分に「assets」は指定できません。asset、liability、equity、revenue、expense のいずれかを指定してください。"
            )
        );
        assert_eq!(
            error(&id),
            (
                INVALID_PARAMS,
                "勘定科目ID「cash」の形式が正しくありません。"
            )
        );
    }

    #[tokio::test]
    async fn renames_and_deletes_an_own_account_title() {
        let ledger = InMemoryLedger::default();
        let id = add_books(&ledger).await;

        let renamed = call(
            &ledger,
            "rename_account_title",
            json!({ "tenantId": TENANT_A, "accountTitleId": id, "name": "新聞図書費等" }),
        )
        .await;
        let deleted = call(
            &ledger,
            "delete_account_title",
            json!({ "tenantId": TENANT_A, "accountTitleId": id }),
        )
        .await;

        assert_eq!(answer(&renamed)["name"], json!("新聞図書費等"));
        assert_eq!(answer(&deleted), json!({ "id": id, "deleted": true }));
        assert!(listed(&ledger).await.iter().all(|t| t["id"] != json!(id)));
    }

    #[tokio::test]
    async fn refuses_to_change_a_standard_or_used_account_title() {
        let ledger = InMemoryLedger::default();
        let id = add_books(&ledger).await;
        ledger.reference_account_title(&TenantId::new(TENANT_A).unwrap(), &id.parse().unwrap());

        let standard = call(
            &ledger,
            "rename_account_title",
            json!({ "tenantId": TENANT_A, "accountTitleId": "asset_cash", "name": "手元現金" }),
        )
        .await;
        let used = call(
            &ledger,
            "delete_account_title",
            json!({ "tenantId": TENANT_A, "accountTitleId": id }),
        )
        .await;

        assert_eq!(
            refusal(&standard),
            "勘定科目「asset_cash」は標準の勘定科目のため、名前の変更も削除もできません。"
        );
        assert_eq!(
            refusal(&used),
            format!("勘定科目「{id}」は取引で使われているため、名前の変更も削除もできません。")
        );
    }
}
