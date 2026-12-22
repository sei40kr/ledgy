use application::blue_return;
use application::general_ledger::{self, GeneralLedger};
use application::monthly_trends::{self, MonthlyTrends};
use application::ports::{Ledger, TenantDirectory};
use application::trial_balance::{self, GetBalancesError, TrialBalance};
use domain::account_title::{AccountTitle, ExpenseLine, RevenueLine};
use domain::blue_return::{BlueReturn, Columns, ExpenseItem};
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

use super::account_titles::account_title_id;
use super::fiscal_years::{FiscalYearParams, fiscal_year_id, not_found};
use super::fixed_assets::depreciation_value;
use super::{LedgyServer, answer, not_a_member, principal, read_failure, refused, tenant_id};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct GeneralLedgerParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The fiscal year's ID, as create_fiscal_year or list_fiscal_years returned it.
    fiscal_year_id: String,
    /// The account title, by the ID list_account_titles returns.
    account_title_id: String,
}

#[tool_router(router = balance_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Get the trial balance of a fiscal year: each account title with an opening balance or bookings in the year, with its opening balance, the year's debit and credit totals, and its closing balance, all in yen, then the debit and credit totals of every row. A balance is debits minus credits, negative when credits are larger. Opening balances are derived from every earlier fiscal year: balance sheet account titles carry over, and the rest start at zero, folded into 元入金."
    )]
    async fn get_trial_balance(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        match trial_balance::get_trial_balance(&*self.ledger, &principal, &tenant_id, year).await {
            Ok(trial_balance) => answer(trial_balance_value(&trial_balance)),
            Err(error) => refusal("get_trial_balance", error),
        }
    }

    #[tool(
        description = "Get the monthly trends of a fiscal year: each month of its period, oldest first, as YYYY-MM, with a row for each account title with an opening balance or bookings in the year giving the month's debit and credit totals and its closing balance, all in yen, then the month's revenue (credits minus debits of revenue account titles), expense (debits minus credits of expense account titles), and profit (revenue minus expense). A balance is debits minus credits, negative when credits are larger. The first month opens with the year's opening balances, derived from every earlier fiscal year as the trial balance derives them, so a revenue's or expense's balance runs on from the start of the year."
    )]
    async fn get_monthly_trends(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        match monthly_trends::get_monthly_trends(&*self.ledger, &principal, &tenant_id, year).await
        {
            Ok(trends) => answer(monthly_trends_value(&trends)),
            Err(error) => refusal("get_monthly_trends", error),
        }
    }

    #[tool(
        description = "Get the 青色申告決算書 (一般用) of a fiscal year: its 損益計算書 (incomeStatement) and 貸借対照表 (balanceSheet), each line the sum of the balances of the account titles reported on it, in yen as the form prints it: an asset or expense as debits minus credits, a revenue, liability, or 元入金 as credits minus debits. incomeStatement holds revenues, the parts of 売上(収入)金額 (雑収入を含む), whose sum is salesTotal; purchases, 仕入金額, the whole of 売上原価 since Ledgy records no 期首・期末商品棚卸高; grossProfit, 差引金額 after 売上原価; expenses, the 経費 lines from 租税公課 to 雑費 in form order, with a line named after each その他 account title that has an amount; expensesTotal, 経費の計; netProfit, 差引金額 after 経費; familyEmployeeSalaries, 専従者給与; and income, 青色申告特別控除前の所得金額. Ledgy records no 引当金 or 準備金 and computes neither 青色申告特別控除 nor tax. balanceSheet gives each line an opening (期首) and closing (期末) column: assets, each asset account title with a balance at either end; ownerDrawings, 事業主貸; assetsTotal; liabilities, each liability account title with a balance at either end; ownerContributions, 事業主借; capital, 元入金; income, 青色申告特別控除前の所得金額; and liabilitiesAndCapitalTotal. Opening balances are derived from every earlier fiscal year as the trial balance derives them. depreciation is the 減価償却費の計算, computed from the fixed asset register: a row per asset in service during the year, held at a book value, or still being expensed, in register order. Each row gives name; acquiredIn, 取得年月 as YYYY-MM; cost, ㋑取得価額; guaranteeAmount, the 償却保証額 printed under it for decliningBalance, else null; base, ㋺償却の基礎になる金額; method and methodName, 償却方法 (null where the form prints —); usefulLife, 耐用年数; rate, ㋩償却率又は改定償却率 as a decimal string or 1/3; months, ㋥本年中の償却期間 out of 12 (null where the form prints —); ordinaryDepreciation, ㋭; specialDepreciation, ㋬割増(特別)償却費, always 0; depreciationTotal, ㋣; businessShare, ㋠事業専用割合 in percent; businessAmount, ㋷本年分の必要経費算入額, whose sum is the 減価償却費 line; householdAmount, the rest; closingBookValue, ㋦未償却残高(期末残高); and note, 摘要 (措法28の2, 改定償却, or the disposal day)."
    )]
    async fn get_blue_return(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        match blue_return::get_blue_return(&*self.ledger, &principal, &tenant_id, year).await {
            Ok(blue_return) => answer(blue_return_value(&blue_return)),
            Err(error) => refusal("get_blue_return", error),
        }
    }

    #[tool(
        description = "Get the general ledger of one account title over a fiscal year: its opening balance, then each live transaction of the year booked to it, by date and then ID, with the memos of the lines booked to it, the account titles booked against it, its debit and credit in yen, and the balance after it, then the closing balance. A balance is debits minus credits, negative when credits are larger. A transaction just written may take a moment to appear."
    )]
    async fn get_general_ledger(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<GeneralLedgerParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        let id = account_title_id(&params.account_title_id)?;
        match general_ledger::get_general_ledger(&*self.ledger, &principal, &tenant_id, year, id)
            .await
        {
            Ok(ledger) => answer(general_ledger_value(&ledger)),
            Err(error) => refusal("get_general_ledger", error),
        }
    }
}

fn refusal(tool: &str, error: GetBalancesError) -> Result<CallToolResult, ErrorData> {
    match error {
        GetBalancesError::NotAMember(error) => not_a_member(error),
        GetBalancesError::FiscalYearNotFound(error) => refused(not_found(&error.id)),
        GetBalancesError::AccountTitleNotFound(error) => {
            refused(format!("勘定科目「{}」はありません。", error.id))
        }
        GetBalancesError::Storage(error) => read_failure(tool, error),
    }
}

fn trial_balance_value(trial_balance: &TrialBalance) -> Value {
    let rows: Vec<Value> = trial_balance
        .rows
        .iter()
        .map(|(account_title, row)| {
            json!({
                "accountTitleId": row.account_title_id.to_string(),
                "name": account_title.name(),
                "category": account_title.category().spelling(),
                "line": account_title.line().spelling(),
                "opening": row.opening.value(),
                "debit": row.debit,
                "credit": row.credit,
                "closing": row.closing.value(),
            })
        })
        .collect();
    json!({
        "rows": rows,
        "totals": { "debit": trial_balance.totals.debit, "credit": trial_balance.totals.credit },
    })
}

fn monthly_trends_value(trends: &MonthlyTrends) -> Value {
    let months: Vec<Value> = trends
        .months
        .iter()
        .map(|trend| {
            let rows: Vec<Value> = trend
                .rows
                .iter()
                .map(|row| {
                    json!({
                        "accountTitleId": row.account_title_id.to_string(),
                        "name": trends.names.account_titles.get(&row.account_title_id),
                        "debit": row.debit,
                        "credit": row.credit,
                        "closing": row.closing.value(),
                    })
                })
                .collect();
            json!({
                "month": format!("{:04}-{:02}", trend.month.year(), trend.month.month()),
                "rows": rows,
                "revenue": trend.revenue(),
                "expense": trend.expense(),
                "profit": trend.profit(),
            })
        })
        .collect();
    json!({ "months": months })
}

fn blue_return_value(blue_return: &BlueReturn) -> Value {
    let statement = &blue_return.income_statement;
    let revenues: Vec<Value> = statement
        .revenues
        .iter()
        .map(|(line, amount)| {
            json!({ "line": line.spelling(), "name": revenue_line_name(*line), "amount": amount })
        })
        .collect();
    let expenses: Vec<Value> = statement
        .expenses
        .iter()
        .map(|(item, amount)| match item {
            ExpenseItem::Line(line) => {
                json!({ "line": line.spelling(), "name": expense_line_name(*line), "amount": amount })
            }
            ExpenseItem::Other(account_title) => json!({
                "line": ExpenseLine::OtherExpenses.spelling(),
                "accountTitleId": account_title.id().to_string(),
                "name": account_title.name(),
                "amount": amount,
            }),
        })
        .collect();
    let sheet = &blue_return.balance_sheet;
    let columns =
        |columns: Columns| json!({ "opening": columns.opening, "closing": columns.closing });
    let rows = |rows: &[(AccountTitle, Columns)]| -> Vec<Value> {
        rows.iter()
            .map(|(account_title, columns)| {
                json!({
                    "accountTitleId": account_title.id().to_string(),
                    "name": account_title.name(),
                    "opening": columns.opening,
                    "closing": columns.closing,
                })
            })
            .collect()
    };
    json!({
        "incomeStatement": {
            "revenues": revenues,
            "salesTotal": statement.sales_total(),
            "purchases": statement.purchases,
            "grossProfit": statement.gross_profit(),
            "expenses": expenses,
            "expensesTotal": statement.expenses_total(),
            "netProfit": statement.net_profit(),
            "familyEmployeeSalaries": statement.family_employee_salaries,
            "income": statement.income(),
        },
        "balanceSheet": {
            "assets": rows(&sheet.assets),
            "ownerDrawings": columns(sheet.owner_drawings),
            "assetsTotal": columns(sheet.assets_total()),
            "liabilities": rows(&sheet.liabilities),
            "ownerContributions": columns(sheet.owner_contributions),
            "capital": columns(sheet.capital),
            "income": columns(sheet.income),
            "liabilitiesAndCapitalTotal": columns(sheet.liabilities_and_capital_total()),
        },
        "depreciation": blue_return
            .depreciation
            .iter()
            .map(depreciation_value)
            .collect::<Vec<_>>(),
    })
}

/// The name the 青色申告決算書 prints for a revenue line.
fn revenue_line_name(line: RevenueLine) -> &'static str {
    match line {
        RevenueLine::Sales => "売上",
        RevenueLine::HouseholdConsumption => "家事消費",
        RevenueLine::MiscIncome => "雑収入",
    }
}

/// The name the 青色申告決算書 prints for an expense line.
fn expense_line_name(line: ExpenseLine) -> &'static str {
    match line {
        ExpenseLine::Purchases => "仕入金額",
        ExpenseLine::TaxesAndDues => "租税公課",
        ExpenseLine::PackingAndFreight => "荷造運賃",
        ExpenseLine::Utilities => "水道光熱費",
        ExpenseLine::Travel => "旅費交通費",
        ExpenseLine::Communication => "通信費",
        ExpenseLine::Advertising => "広告宣伝費",
        ExpenseLine::Entertainment => "接待交際費",
        ExpenseLine::Insurance => "損害保険料",
        ExpenseLine::Repairs => "修繕費",
        ExpenseLine::Supplies => "消耗品費",
        ExpenseLine::DepreciationExpense => "減価償却費",
        ExpenseLine::Welfare => "福利厚生費",
        ExpenseLine::Wages => "給料賃金",
        ExpenseLine::Outsourcing => "外注工賃",
        ExpenseLine::InterestAndDiscount => "利子割引料",
        ExpenseLine::Rent => "地代家賃",
        ExpenseLine::BadDebts => "貸倒金",
        ExpenseLine::OtherExpenses => "その他",
        ExpenseLine::MiscExpenses => "雑費",
        ExpenseLine::FamilyEmployeeSalary => "専従者給与",
    }
}

fn general_ledger_value(ledger: &GeneralLedger) -> Value {
    let entries: Vec<Value> = ledger
        .entries
        .iter()
        .map(|entry| {
            let counterparts: Vec<Value> = entry
                .counterparts
                .iter()
                .map(|id| {
                    json!({ "id": id.to_string(), "name": ledger.names.account_titles.get(id) })
                })
                .collect();
            json!({
                "date": entry.date.to_string(),
                "transactionId": entry.transaction_id.as_str(),
                "memos": entry.memos,
                "counterparts": counterparts,
                "debit": entry.debit,
                "credit": entry.credit,
                "balance": entry.balance.value(),
            })
        })
        .collect();
    json!({
        "opening": ledger.opening.value(),
        "entries": entries,
        "closing": ledger.closing.value(),
    })
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;

    use crate::testing::{TENANT_A, YEAR_2026, answer, call, refusal, with_2026};

    use super::*;

    const ID: &str = "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d";

    /// A ledger where tenant `TENANT_A` has fiscal year 2026, open, with 1,100 yen
    /// of 消耗品費 paid in cash on 2026-01-15.
    async fn ledger() -> InMemoryLedger {
        let ledger = with_2026();
        let recorded = call(
            &ledger,
            "record_transaction",
            json!({
                "tenantId": TENANT_A,
                "transactionId": ID,
                "date": "2026-01-15",
                "lines": [{
                    "debit": { "accountTitleId": "expense_supplies", "amount": 1_100 },
                    "credit": { "accountTitleId": "asset_cash", "amount": 1_100 },
                    "memo": "コピー用紙",
                }],
            }),
        )
        .await;
        answer(&recorded);
        ledger
    }

    #[tokio::test]
    async fn answers_the_trial_balance_of_a_year() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_trial_balance",
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 }),
        )
        .await;

        assert_eq!(
            answer(&response),
            json!({
                "rows": [
                    {
                        "accountTitleId": "asset_cash",
                        "name": "現金",
                        "category": "asset",
                        "line": "balanceSheet",
                        "opening": 0,
                        "debit": 0,
                        "credit": 1_100,
                        "closing": -1_100,
                    },
                    {
                        "accountTitleId": "expense_supplies",
                        "name": "消耗品費",
                        "category": "expense",
                        "line": "supplies",
                        "opening": 0,
                        "debit": 1_100,
                        "credit": 0,
                        "closing": 1_100,
                    },
                ],
                "totals": { "debit": 1_100, "credit": 1_100 },
            })
        );
    }

    #[tokio::test]
    async fn answers_the_monthly_trends_of_a_year() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_monthly_trends",
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 }),
        )
        .await;

        let months = answer(&response)["months"].as_array().unwrap().clone();
        let month = |month: &str, cash: [i64; 3], supplies: [i64; 3], flows: [i64; 3]| {
            let row = |id: &str, name: &str, [debit, credit, closing]: [i64; 3]| json!({ "accountTitleId": id, "name": name, "debit": debit, "credit": credit, "closing": closing });
            json!({
                "month": month,
                "rows": [row("asset_cash", "現金", cash), row("expense_supplies", "消耗品費", supplies)],
                "revenue": flows[0],
                "expense": flows[1],
                "profit": flows[2],
            })
        };
        assert_eq!(months.len(), 12);
        assert_eq!(
            months[0],
            month(
                "2026-01",
                [0, 1_100, -1_100],
                [1_100, 0, 1_100],
                [0, 1_100, -1_100]
            )
        );
        assert_eq!(
            months[11],
            month("2026-12", [0, 0, -1_100], [0, 0, 1_100], [0, 0, 0])
        );
    }

    #[tokio::test]
    async fn answers_the_blue_return_of_a_year_line_by_line() {
        let ledger = ledger().await;
        let fees = call(
            &ledger,
            "record_transaction",
            json!({
                "tenantId": TENANT_A,
                "transactionId": "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0e",
                "date": "2026-02-01",
                "lines": [{
                    "debit": { "accountTitleId": "expense_fees", "amount": 300 },
                    "credit": { "accountTitleId": "asset_cash", "amount": 300 },
                }],
            }),
        )
        .await;
        answer(&fees);

        let response = call(
            &ledger,
            "get_blue_return",
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 }),
        )
        .await;

        let line = |line: &str, name: &str, amount: i64| json!({ "line": line, "name": name, "amount": amount });
        let mut expenses: Vec<Value> = [
            ("taxesAndDues", "租税公課"),
            ("packingAndFreight", "荷造運賃"),
            ("utilities", "水道光熱費"),
            ("travel", "旅費交通費"),
            ("communication", "通信費"),
            ("advertising", "広告宣伝費"),
            ("entertainment", "接待交際費"),
            ("insurance", "損害保険料"),
            ("repairs", "修繕費"),
            ("supplies", "消耗品費"),
            ("depreciationExpense", "減価償却費"),
            ("welfare", "福利厚生費"),
            ("wages", "給料賃金"),
            ("outsourcing", "外注工賃"),
            ("interestAndDiscount", "利子割引料"),
            ("rent", "地代家賃"),
            ("badDebts", "貸倒金"),
        ]
        .into_iter()
        .map(|(spelling, name)| line(spelling, name, if name == "消耗品費" { 1_100 } else { 0 }))
        .collect();
        expenses.push(json!({
            "line": "otherExpenses",
            "accountTitleId": "expense_fees",
            "name": "支払手数料",
            "amount": 300,
        }));
        expenses.push(line("miscExpenses", "雑費", 0));
        let columns =
            |opening: i64, closing: i64| json!({ "opening": opening, "closing": closing });
        assert_eq!(
            answer(&response),
            json!({
                "incomeStatement": {
                    "revenues": [
                        line("sales", "売上", 0),
                        line("householdConsumption", "家事消費", 0),
                        line("miscIncome", "雑収入", 0),
                    ],
                    "salesTotal": 0,
                    "purchases": 0,
                    "grossProfit": 0,
                    "expenses": expenses,
                    "expensesTotal": 1_400,
                    "netProfit": -1_400,
                    "familyEmployeeSalaries": 0,
                    "income": -1_400,
                },
                "balanceSheet": {
                    "assets": [
                        { "accountTitleId": "asset_cash", "name": "現金", "opening": 0, "closing": -1_400 },
                    ],
                    "ownerDrawings": columns(0, 0),
                    "assetsTotal": columns(0, -1_400),
                    "liabilities": [],
                    "ownerContributions": columns(0, 0),
                    "capital": columns(0, 0),
                    "income": columns(0, -1_400),
                    "liabilitiesAndCapitalTotal": columns(0, -1_400),
                },
                "depreciation": [],
            })
        );
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_lacks_as_a_tool_error() {
        let ledger = ledger().await;
        let missing = "0192f5c4-8a3e-4b21-9c4d-5e6f7a8b9c0d";

        let response = call(
            &ledger,
            "get_trial_balance",
            json!({ "tenantId": TENANT_A, "fiscalYearId": missing }),
        )
        .await;

        assert_eq!(
            refusal(&response),
            format!("会計年度「{missing}」はありません。")
        );
    }

    #[tokio::test]
    async fn answers_the_general_ledger_of_an_account_title() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_general_ledger",
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026, "accountTitleId": "asset_cash" }),
        )
        .await;

        assert_eq!(
            answer(&response),
            json!({
                "opening": 0,
                "entries": [{
                    "date": "2026-01-15",
                    "transactionId": ID,
                    "memos": ["コピー用紙"],
                    "counterparts": [{ "id": "expense_supplies", "name": "消耗品費" }],
                    "debit": 0,
                    "credit": 1_100,
                    "balance": -1_100,
                }],
                "closing": -1_100,
            })
        );
    }

    #[tokio::test]
    async fn refuses_an_account_title_the_tenant_lacks_as_a_tool_error() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_general_ledger",
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026, "accountTitleId": "asset_nothing" }),
        )
        .await;

        assert_eq!(
            refusal(&response),
            "勘定科目「asset_nothing」はありません。"
        );
    }
}
