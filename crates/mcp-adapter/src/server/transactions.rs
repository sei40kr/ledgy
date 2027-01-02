use std::collections::BTreeMap;
use std::num::NonZeroU64;

use application::change_transaction;
use application::get_account_title_names::{GetNamesError, get_account_title_names};
use application::get_partner_names::get_partner_names;
use application::get_supporting_document_file_names::get_supporting_document_file_names;
use application::get_tag_names::get_tag_names;
use application::get_transaction::{self, GetTransactionError, TransactionHistory};
use application::list_transactions::{self, Limit, ListTransactionsError, TransactionFilter};
use application::ports::{Ledger, Position, TenantDirectory};
use application::principal::Principal;
use application::record_transaction::{self, ContentInput, SideInput, WriteTransactionError};
use chrono::{NaiveDate, SecondsFormat, Utc};
use domain::ids::{
    AccountTitleId, PartnerId, RevisionNumber, SupportingDocumentId, TagId, TenantId, TransactionId,
};
use domain::money::{MAX_SAFE_YEN, MonetaryAmount, PositiveMonetaryAmount};
use domain::transaction::{
    Line, LineSides, LiveTransaction, MAX_LINES, Side, SystemTransaction, Transaction,
    TransactionContent, TransactionContentError, UserTransaction,
};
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

use super::account_titles::{account_title_id, tax_category};
use super::household_apportionment::household_part_out_of_range;
use super::partners::partner_id;
use super::supporting_documents::{self, supporting_document_id};
use super::tags::tag_id;
use super::{
    LedgyServer, answer, conflict, names_refusal, not_a_member, principal, read_failure, refused,
    tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SideParams {
    /// The account title the side books to, by the ID list_account_titles returns.
    account_title_id: String,
    /// The amount in yen, a positive integer.
    #[schemars(range(min = 1, max = MAX_SAFE_YEN))]
    amount: i64,
    /// The consumption tax category. Omit it to take the account title's default.
    #[schemars(extend("enum" = domain::account_title::TaxCategory::SPELLINGS))]
    tax_category: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct LineParams {
    /// The debit side. A line has a debit side, a credit side, or both.
    debit: Option<SideParams>,
    /// The credit side.
    credit: Option<SideParams>,
    /// A note on the line.
    memo: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ContentParams {
    /// The date, YYYY-MM-DD, which must fall in an open fiscal year.
    date: String,
    /// From 1 to 50 lines. The debit total must equal the credit total.
    lines: Vec<LineParams>,
    /// The partners the transaction names, by the IDs list_partners returns.
    #[serde(default)]
    partner_ids: Vec<String>,
    /// The tags the transaction names, by the IDs list_tags returns.
    #[serde(default)]
    tag_ids: Vec<String>,
    /// The registered supporting documents that evidence the transaction, by the IDs
    /// list_supporting_documents returns.
    #[serde(default)]
    supporting_document_ids: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RecordTransactionParams {
    /// The tenant (set of books) to record the transaction in.
    tenant_id: String,
    /// A new UUID the client chooses, lowercase and hyphenated. Sending the same request again
    /// with the same ID returns the transaction recorded the first time.
    transaction_id: String,
    #[serde(flatten)]
    content: ContentParams,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UpdateTransactionParams {
    /// The tenant (set of books) the transaction belongs to.
    tenant_id: String,
    /// The transaction's ID.
    transaction_id: String,
    /// The revision the update is based on: the transaction's current revision when it was last
    /// read. The update is refused if another change made a later one current.
    #[schemars(range(min = 1))]
    base_revision: u64,
    #[serde(flatten)]
    content: ContentParams,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DeleteTransactionParams {
    /// The tenant (set of books) the transaction belongs to.
    tenant_id: String,
    /// The transaction's ID.
    transaction_id: String,
    /// The revision the deletion is based on: the transaction's current revision when it was
    /// last read. The deletion is refused if another change made a later one current.
    #[schemars(range(min = 1))]
    base_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct GetTransactionParams {
    /// The tenant (set of books) the transaction belongs to.
    tenant_id: String,
    /// The transaction's ID.
    transaction_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ListTransactionsParams {
    /// The tenant (set of books) to list.
    tenant_id: String,
    /// The first date, YYYY-MM-DD, inclusive.
    from: Option<String>,
    /// The last date, YYYY-MM-DD, inclusive.
    to: Option<String>,
    /// Only transactions with a side on this account title.
    account_title_id: Option<String>,
    /// Only transactions that name this partner.
    partner_id: Option<String>,
    /// Only transactions that name this tag.
    tag_id: Option<String>,
    /// The nextCursor of the previous page, to continue from where it ended.
    cursor: Option<String>,
    /// The most transactions to return, 50 when omitted.
    #[schemars(range(min = 1, max = Limit::MAX))]
    limit: Option<u64>,
}

#[tool_router(router = transaction_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Record a transaction: lines whose debit and credit totals are equal, dated in an open fiscal year, optionally naming partners, tags, and the supporting documents that evidence it. A side without a tax category takes its account title's default. For an expense with a household apportionment (家事按分), give the whole amount: the household part is booked automatically. Returns the transaction at revision 1."
    )]
    async fn record_transaction(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<RecordTransactionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = transaction_id(params.transaction_id)?;
        let content = content(params.content)?;
        let result = record_transaction::record_transaction(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            content,
            Utc::now(),
        )
        .await;
        self.written("record_transaction", &principal, &tenant_id, result)
            .await
    }

    #[tool(
        description = "Correct a transaction by replacing its date, lines, partners, tags, and supporting documents. The change is recorded as the next revision, and the earlier revisions stay readable. Both the date it had and the new date must fall in open fiscal years. A transaction whose system is true is refused."
    )]
    async fn update_transaction(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<UpdateTransactionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = transaction_id(params.transaction_id)?;
        let content = content(params.content)?;
        let result = change_transaction::update_transaction(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            revision(params.base_revision)?,
            content,
            Utc::now(),
        )
        .await;
        self.written("update_transaction", &principal, &tenant_id, result)
            .await
    }

    #[tool(
        description = "Delete a transaction. Nothing is erased: the deletion is recorded as the next revision, and the transaction stops counting toward the books. Its date must fall in an open fiscal year. A transaction whose system is true is refused."
    )]
    async fn delete_transaction(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<DeleteTransactionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = transaction_id(params.transaction_id)?;
        let result = change_transaction::delete_transaction(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            revision(params.base_revision)?,
            Utc::now(),
        )
        .await;
        self.written("delete_transaction", &principal, &tenant_id, result)
            .await
    }

    #[tool(
        description = "Get a transaction, live or deleted, with every revision: what each recorded, who recorded it and when, and whether it recorded, updated, or deleted the transaction. A transaction whose system is true was made automatically: no user can update or delete it, and it has no revisions."
    )]
    async fn get_transaction(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<GetTransactionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = transaction_id(params.transaction_id)?;
        match get_transaction::get_transaction(&*self.ledger, &principal, &tenant_id, id).await {
            Ok(found) => {
                let contents: Vec<_> = match &found.transaction {
                    Transaction::User(_) => found.revisions.iter().map(|r| &r.content).collect(),
                    Transaction::System(system) => vec![&system.content],
                };
                match self
                    .read_names(&principal, &tenant_id, &contents)
                    .await
                    .all()
                {
                    Ok(names_by_id) => answer(history(&found, &names_by_id)),
                    Err(error) => names_refusal("get_transaction", error),
                }
            }
            Err(GetTransactionError::NotAMember(error)) => not_a_member(error),
            Err(GetTransactionError::NotFound(error)) => {
                refused(format!("取引「{}」はありません。", error.id.as_str()))
            }
            Err(GetTransactionError::Storage(error)) => read_failure("get_transaction", error),
        }
    }

    #[tool(
        description = "List live transactions by date and then ID, optionally only those between two dates or with a side on an account title, naming a partner, or naming a tag. When more remain, nextCursor continues the list. A transaction just written may take a moment to appear. A transaction whose system is true was made automatically: no user can update or delete it, and it has no revision."
    )]
    async fn list_transactions(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ListTransactionsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let filter = TransactionFilter {
            from: params.from.as_deref().map(date).transpose()?,
            to: params.to.as_deref().map(date).transpose()?,
            account_title_id: params
                .account_title_id
                .as_deref()
                .map(account_title_id)
                .transpose()?,
            partner_id: params.partner_id.map(partner_id).transpose()?,
            tag_id: params.tag_id.map(tag_id).transpose()?,
            after: params.cursor.as_deref().map(position).transpose()?,
            limit: params
                .limit
                .map(limit)
                .transpose()?
                .unwrap_or(Limit::DEFAULT),
        };
        match list_transactions::list_transactions(&*self.ledger, &principal, &tenant_id, filter)
            .await
        {
            Ok(list) => {
                let contents: Vec<_> = list
                    .transactions
                    .iter()
                    .map(LiveTransaction::content)
                    .collect();
                match self
                    .read_names(&principal, &tenant_id, &contents)
                    .await
                    .all()
                {
                    Ok(names_by_id) => answer(json!({
                        "transactions": list
                            .transactions
                            .into_iter()
                            .map(|live| match live {
                                LiveTransaction::User(live) => {
                                    transaction(&live.into(), &names_by_id)
                                }
                                LiveTransaction::System(system) => {
                                    system_transaction(&system, &names_by_id)
                                }
                            })
                            .collect::<Vec<_>>(),
                        "nextCursor": list.next.as_ref().map(cursor),
                    })),
                    Err(error) => names_refusal("list_transactions", error),
                }
            }
            Err(ListTransactionsError::NotAMember(error)) => not_a_member(error),
            Err(ListTransactionsError::Storage(error)) => read_failure("list_transactions", error),
        }
    }
}

impl<L: Ledger, D> LedgyServer<L, D> {
    /// The written transaction, or the refusal of the write. The write stands
    /// even if names cannot be read, so the answer then leaves those null
    /// rather than reporting a failure the client would take for the write's.
    async fn written(
        &self,
        tool: &str,
        principal: &Principal,
        tenant_id: &TenantId,
        result: Result<UserTransaction, WriteTransactionError>,
    ) -> Result<CallToolResult, ErrorData> {
        let written = match result {
            Ok(written) => written,
            Err(error) => return write_refusal(tool, error),
        };
        let names_by_id = self
            .read_names(principal, tenant_id, &[&written.current().content])
            .await
            .readable(tool);
        answer(transaction(&written, &names_by_id))
    }

    /// The names `contents` show, read at the same time. A kind of item none
    /// of them names is not read.
    pub(super) async fn read_names(
        &self,
        principal: &Principal,
        tenant_id: &TenantId,
        contents: &[&TransactionContent],
    ) -> TransactionNameReads {
        let ledger = &*self.ledger;
        let shown = |shows: fn(&TransactionContent) -> bool| contents.iter().any(|c| shows(c));
        let (account_title_names, partner_names, tag_names, supporting_document_file_names) = tokio::join!(
            read_if(
                !contents.is_empty(),
                get_account_title_names(ledger, principal, tenant_id)
            ),
            read_if(
                shown(|c| !c.partners().is_empty()),
                get_partner_names(ledger, principal, tenant_id)
            ),
            read_if(
                shown(|c| !c.tags().is_empty()),
                get_tag_names(ledger, principal, tenant_id)
            ),
            read_if(
                shown(|c| !c.supporting_documents().is_empty()),
                get_supporting_document_file_names(ledger, principal, tenant_id)
            ),
        );
        TransactionNameReads {
            account_title_names,
            partner_names,
            tag_names,
            supporting_document_file_names,
        }
    }
}

type NamesById<K> = BTreeMap<K, String>;

async fn read_if<K>(
    needed: bool,
    read: impl Future<Output = Result<NamesById<K>, GetNamesError>>,
) -> Result<NamesById<K>, GetNamesError> {
    if needed {
        read.await
    } else {
        Ok(BTreeMap::new())
    }
}

/// The names a transaction is shown with.
pub(super) struct TransactionNamesById {
    account_title_names: NamesById<AccountTitleId>,
    partner_names: NamesById<PartnerId>,
    tag_names: NamesById<TagId>,
    supporting_document_file_names: NamesById<SupportingDocumentId>,
}

/// [`TransactionNamesById`], each kind of which may have failed to be read.
pub(super) struct TransactionNameReads {
    account_title_names: Result<NamesById<AccountTitleId>, GetNamesError>,
    partner_names: Result<NamesById<PartnerId>, GetNamesError>,
    tag_names: Result<NamesById<TagId>, GetNamesError>,
    supporting_document_file_names: Result<NamesById<SupportingDocumentId>, GetNamesError>,
}

impl TransactionNameReads {
    fn all(self) -> Result<TransactionNamesById, GetNamesError> {
        Ok(TransactionNamesById {
            account_title_names: self.account_title_names?,
            partner_names: self.partner_names?,
            tag_names: self.tag_names?,
            supporting_document_file_names: self.supporting_document_file_names?,
        })
    }

    /// The names that were read. A failure goes to the log and leaves its
    /// kind empty.
    pub(super) fn readable(self, tool: &str) -> TransactionNamesById {
        fn or_empty<K>(tool: &str, read: Result<NamesById<K>, GetNamesError>) -> NamesById<K> {
            read.unwrap_or_else(|error| {
                eprintln!("{tool}: written, but names could not be read: {error:?}");
                BTreeMap::new()
            })
        }
        TransactionNamesById {
            account_title_names: or_empty(tool, self.account_title_names),
            partner_names: or_empty(tool, self.partner_names),
            tag_names: or_empty(tool, self.tag_names),
            supporting_document_file_names: or_empty(tool, self.supporting_document_file_names),
        }
    }
}

fn limit(limit: u64) -> Result<Limit, ErrorData> {
    Limit::new(limit).map_err(|error| {
        ErrorData::invalid_params(
            format!(
                "limit「{}」は1以上{}以下で指定してください。",
                error.limit,
                Limit::MAX
            ),
            None,
        )
    })
}

fn cursor(position: &Position) -> String {
    format!("{}#{}", position.date, position.id.as_str())
}

fn position(cursor: &str) -> Result<Position, ErrorData> {
    cursor
        .split_once('#')
        .and_then(|(date, id)| {
            Some(Position {
                date: NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?,
                id: TransactionId::new(id).ok()?,
            })
        })
        .ok_or_else(|| {
            ErrorData::invalid_params(
                format!("cursor「{cursor}」は読み取れません。前のページの nextCursor をそのまま指定してください。"),
                None,
            )
        })
}

fn transaction_id(id: String) -> Result<TransactionId, ErrorData> {
    TransactionId::new(id.as_str()).map_err(|_| {
        ErrorData::invalid_params(
            format!("取引ID「{id}」は小文字のUUID（例: 0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d）で指定してください。"),
            None,
        )
    })
}

fn revision(number: u64) -> Result<RevisionNumber, ErrorData> {
    NonZeroU64::new(number)
        .map(RevisionNumber::new)
        .ok_or_else(|| {
            ErrorData::invalid_params("baseRevision は1以上の整数で指定してください。", None)
        })
}

pub(super) fn date(date: &str) -> Result<NaiveDate, ErrorData> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| {
        ErrorData::invalid_params(
            format!("日付「{date}」は YYYY-MM-DD の形式で指定してください。"),
            None,
        )
    })
}

fn content(params: ContentParams) -> Result<ContentInput, ErrorData> {
    Ok(ContentInput {
        date: date(&params.date)?,
        lines: params
            .lines
            .into_iter()
            .enumerate()
            .map(|(index, line)| line_input(index + 1, line))
            .collect::<Result<_, _>>()?,
        partners: params
            .partner_ids
            .into_iter()
            .map(partner_id)
            .collect::<Result<_, _>>()?,
        tags: params
            .tag_ids
            .into_iter()
            .map(tag_id)
            .collect::<Result<_, _>>()?,
        supporting_documents: params
            .supporting_document_ids
            .into_iter()
            .map(supporting_document_id)
            .collect::<Result<_, _>>()?,
    })
}

/// Line `number`, counting from 1, as the usecase takes it.
fn line_input(number: usize, line: LineParams) -> Result<Line<SideInput>, ErrorData> {
    let side = |side: Option<SideParams>| side.map(side_input).transpose();
    let sides = match (side(line.debit)?, side(line.credit)?) {
        (Some(debit), Some(credit)) => LineSides::Both { debit, credit },
        (Some(debit), None) => LineSides::Debit(debit),
        (None, Some(credit)) => LineSides::Credit(credit),
        (None, None) => {
            return Err(ErrorData::invalid_params(
                format!("{number}行目に借方 (debit) か貸方 (credit) を指定してください。"),
                None,
            ));
        }
    };
    Ok(Line {
        sides,
        memo: line.memo.unwrap_or_default(),
    })
}

fn side_input(side: SideParams) -> Result<SideInput, ErrorData> {
    let amount = MonetaryAmount::new(side.amount)
        .ok()
        .and_then(|amount| PositiveMonetaryAmount::new(amount).ok())
        .ok_or_else(|| {
            ErrorData::invalid_params(
                format!(
                    "金額「{}」は1以上{MAX_SAFE_YEN}以下の整数（円）で指定してください。",
                    side.amount
                ),
                None,
            )
        })?;
    Ok(SideInput {
        account_title_id: account_title_id(&side.account_title_id)?,
        amount,
        tax_category: side.tax_category.as_deref().map(tax_category).transpose()?,
    })
}

pub(super) fn write_refusal(
    tool: &str,
    error: WriteTransactionError,
) -> Result<CallToolResult, ErrorData> {
    use WriteTransactionError as E;
    refused(match error {
        E::NotAMember(error) => return not_a_member(error),
        E::Conflict(_) => return conflict(),
        E::Storage(error) => return write_failure(tool, error),
        E::IdTaken(error) => format!(
            "取引ID「{}」はすでに別の取引に使われています。新しいIDで記録してください。",
            error.id.as_str()
        ),
        E::NotFound(error) => format!("取引「{}」はありません。", error.id.as_str()),
        E::Deleted(error) => format!(
            "取引「{}」は削除されているため、変更できません。",
            error.id.as_str()
        ),
        E::SystemTransaction(error) => format!(
            "取引「{}」はシステムが自動で作成した取引のため、変更も削除もできません。",
            error.id.as_str()
        ),
        E::StaleRevision(error) => format!(
            "取引「{}」のリビジョン{}は最新ではありません。最新のリビジョン{}を確認してから、もう一度お試しください。",
            error.id.as_str(),
            error.base.get(),
            error.current.get()
        ),
        E::AccountTitleNotFound(error) => format!("勘定科目「{}」はありません。", error.id),
        E::TaxCategoryNotAllowed(error) => format!(
            "勘定科目「{}」に消費税区分「{}」は指定できません。",
            error.account_title_id,
            error.tax_category.spelling()
        ),
        E::PartnerNotFound(error) => format!("取引先「{}」はありません。", error.id.as_str()),
        E::TagNotFound(error) => format!("タグ「{}」はありません。", error.id.as_str()),
        E::SupportingDocumentNotFound(error) => supporting_documents::not_found(&error.id),
        E::Invalid(TransactionContentError::NoLines) => {
            "取引には1行以上の行を指定してください。".to_owned()
        }
        E::Invalid(TransactionContentError::TooManyLines { count }) => {
            format!("取引の行は{MAX_LINES}行以内にしてください（{count}行あります）。")
        }
        E::Invalid(TransactionContentError::Unbalanced {
            debit_total,
            credit_total,
        }) => format!(
            "借方合計（{debit_total}円）と貸方合計（{credit_total}円）が一致しません。"
        ),
        E::FiscalYearNotFound(error) => format!(
            "{}年の会計年度はありません。先に会計年度を作成してください。",
            error.id.year()
        ),
        E::FiscalYearClosed(error) => format!(
            "{}年の会計年度は締められているため、その年の取引は記録も変更もできません。",
            error.id.year()
        ),
        E::HouseholdPartOutOfRange(error) => household_part_out_of_range(error),
        E::TooManyChanges(_) => {
            "一度に変える勘定科目・取引先・タグ・証憑が多すぎます。取引を分けるか、変更を何回かに分けてください。"
                .to_owned()
        }
    })
}

fn transaction(transaction: &UserTransaction, names_by_id: &TransactionNamesById) -> Value {
    let current = transaction.current();
    let mut value = content_value(&current.content, names_by_id);
    value["id"] = json!(transaction.id().as_str());
    value["revision"] = json!(current.number.get());
    value["deleted"] = json!(matches!(transaction, UserTransaction::Deleted(_)));
    value["system"] = json!(false);
    value
}

fn system_transaction(
    transaction: &SystemTransaction,
    names_by_id: &TransactionNamesById,
) -> Value {
    let mut value = content_value(&transaction.content, names_by_id);
    value["id"] = json!(transaction.id.as_str());
    value["deleted"] = json!(false);
    value["system"] = json!(true);
    value
}

fn history(history: &TransactionHistory, names_by_id: &TransactionNamesById) -> Value {
    let user = match &history.transaction {
        Transaction::User(user) => user,
        Transaction::System(system) => {
            let mut value = system_transaction(system, names_by_id);
            value["revisions"] = json!([]);
            return value;
        }
    };
    let mut value = transaction(user, names_by_id);
    value["revisions"] = history
        .revisions
        .iter()
        .map(|revision| {
            let mut entry = content_value(&revision.content, names_by_id);
            entry["revision"] = json!(revision.number.get());
            entry["action"] = json!(user.action(revision.number).spelling());
            entry["recordedBy"] = json!(revision.recorded_by.as_str());
            entry["recordedAt"] = json!(
                revision
                    .recorded_at
                    .to_rfc3339_opts(SecondsFormat::AutoSi, true)
            );
            entry
        })
        .collect();
    value
}

pub(super) fn content_value(
    content: &TransactionContent,
    names_by_id: &TransactionNamesById,
) -> Value {
    let lines: Vec<Value> = content
        .lines()
        .iter()
        .map(|line| {
            let mut value = json!({ "memo": line.memo });
            if let Some(debit) = line.sides.debit() {
                value["debit"] = side_value(debit, names_by_id);
            }
            if let Some(credit) = line.sides.credit() {
                value["credit"] = side_value(credit, names_by_id);
            }
            value
        })
        .collect();
    let partners: Vec<Value> = content
        .partners()
        .iter()
        .map(|id| json!({ "id": id.as_str(), "name": names_by_id.partner_names.get(id) }))
        .collect();
    let tags: Vec<Value> = content
        .tags()
        .iter()
        .map(|id| json!({ "id": id.as_str(), "name": names_by_id.tag_names.get(id) }))
        .collect();
    let documents: Vec<Value> = content
        .supporting_documents()
        .iter()
        .map(|id| json!({ "id": id.as_str(), "fileName": names_by_id.supporting_document_file_names.get(id) }))
        .collect();
    json!({
        "date": content.date().to_string(),
        "lines": lines,
        "partners": partners,
        "tags": tags,
        "supportingDocuments": documents,
    })
}

fn side_value(side: &Side, names_by_id: &TransactionNamesById) -> Value {
    let id = side.account_title_id();
    json!({
        "accountTitleId": id.to_string(),
        "accountTitleName": names_by_id.account_title_names.get(&id),
        "amount": side.amount().value(),
        "taxCategory": side.tax_category().spelling(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use application::fakes::InMemoryLedger;
    use application::ports::StorageError;
    use domain::account_title::TaxCategory;
    use domain::concurrency::ConcurrencyVersion;
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::FiscalYearId;

    use crate::server::supporting_documents::tests::uploaded;
    use crate::testing::{
        INTERNAL_ERROR, INVALID_PARAMS, TENANT_A, TENANT_B, answer, call, error, refusal,
    };

    use super::*;

    const ID: &str = "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d";

    /// A ledger where tenant `TENANT_A` has fiscal year 2026, open.
    fn ledger() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        let year =
            OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt).unwrap();
        ledger.put_fiscal_year(&TenantId::new(TENANT_A).unwrap(), year.into());
        ledger
    }

    /// 消耗品費 against 現金, `amount` yen on 2026-01-15.
    fn supplies(amount: i64) -> Value {
        json!({
            "tenantId": TENANT_A,
            "transactionId": ID,
            "date": "2026-01-15",
            "lines": [{
                "debit": { "accountTitleId": "expense_supplies", "amount": amount, "taxCategory": "taxable8" },
                "credit": { "accountTitleId": "asset_cash", "amount": amount },
                "memo": "コピー用紙",
            }],
        })
    }

    #[tokio::test]
    async fn records_a_transaction_and_answers_it_with_the_names_it_shows() {
        let ledger = ledger();
        let partner = call(
            &ledger,
            "create_partner",
            json!({ "tenantId": TENANT_A, "name": "山田商店" }),
        )
        .await;
        let partner_id = answer(&partner)["id"].as_str().unwrap().to_owned();
        let mut arguments = supplies(1_100);
        arguments["partnerIds"] = json!([partner_id]);

        let recorded = call(&ledger, "record_transaction", arguments.clone()).await;
        let retried = call(&ledger, "record_transaction", arguments).await;

        let expected = json!({
            "id": ID,
            "revision": 1,
            "deleted": false,
            "system": false,
            "date": "2026-01-15",
            "lines": [{
                "debit": {
                    "accountTitleId": "expense_supplies",
                    "accountTitleName": "消耗品費",
                    "amount": 1_100,
                    "taxCategory": "taxable8",
                },
                "credit": {
                    "accountTitleId": "asset_cash",
                    "accountTitleName": "現金",
                    "amount": 1_100,
                    "taxCategory": "outOfScope",
                },
                "memo": "コピー用紙",
            }],
            "partners": [{ "id": partner_id, "name": "山田商店" }],
            "tags": [],
            "supportingDocuments": [],
        });
        assert_eq!(answer(&recorded), expected);
        assert_eq!(answer(&retried), expected);
    }

    #[tokio::test]
    async fn refuses_an_unbalanced_transaction_a_taken_id_and_a_missing_year_as_tool_errors() {
        let ledger = ledger();
        let mut unbalanced = supplies(1_000);
        unbalanced["lines"][0]["credit"]["amount"] = json!(999);
        let mut last_year = supplies(1_000);
        last_year["date"] = json!("2025-12-31");

        let unbalanced = call(&ledger, "record_transaction", unbalanced).await;
        call(&ledger, "record_transaction", supplies(1_000)).await;
        let taken = call(&ledger, "record_transaction", supplies(2_000)).await;
        let last_year = call(&ledger, "record_transaction", last_year).await;

        assert_eq!(
            refusal(&unbalanced),
            "借方合計（1000円）と貸方合計（999円）が一致しません。"
        );
        assert_eq!(
            refusal(&taken),
            format!("取引ID「{ID}」はすでに別の取引に使われています。新しいIDで記録してください。")
        );
        assert_eq!(
            refusal(&last_year),
            "2025年の会計年度はありません。先に会計年度を作成してください。"
        );
    }

    #[tokio::test]
    async fn corrects_and_then_deletes_a_transaction_on_its_current_revision() {
        let ledger = ledger();
        call(&ledger, "record_transaction", supplies(1_000)).await;
        let mut correction = supplies(1_200);
        correction["baseRevision"] = json!(1);
        correction["lines"][0]["memo"] = json!("トナー");

        let updated = call(&ledger, "update_transaction", correction).await;
        let deleted = call(
            &ledger,
            "delete_transaction",
            json!({ "tenantId": TENANT_A, "transactionId": ID, "baseRevision": 2 }),
        )
        .await;

        let updated = answer(&updated);
        assert_eq!(updated["revision"], json!(2));
        assert_eq!(updated["lines"][0]["debit"]["amount"], json!(1_200));
        assert_eq!(updated["lines"][0]["memo"], json!("トナー"));
        let deleted = answer(&deleted);
        assert_eq!(
            (&deleted["revision"], &deleted["deleted"]),
            (&json!(3), &json!(true))
        );
        assert_eq!(deleted["lines"], updated["lines"]);
    }

    /// The books of `ledger`, which open once more, for the tool's own
    /// usecase, and then fail, for the names.
    fn failing_to_name(ledger: &InMemoryLedger) -> InMemoryLedger {
        ledger.failing_after(
            1,
            StorageError {
                message: "throttled".to_owned(),
            },
        )
    }

    #[tokio::test]
    async fn answers_a_write_that_succeeded_with_null_names_when_they_cannot_be_read() {
        let ledger = ledger();
        let mut correction = supplies(1_200);
        correction["baseRevision"] = json!(1);
        let key = json!({ "tenantId": TENANT_A, "transactionId": ID });
        let mut deletion = key.clone();
        deletion["baseRevision"] = json!(2);
        let writes = [
            ("record_transaction", supplies(1_000), 1_000),
            ("update_transaction", correction, 1_200),
            ("delete_transaction", deletion, 1_200),
        ];

        for (revision, (tool, arguments, amount)) in (1..).zip(writes) {
            let written = answer(&call(&failing_to_name(&ledger), tool, arguments).await);

            assert_eq!(written["id"], json!(ID), "{tool}");
            assert_eq!(written["revision"], json!(revision), "{tool}");
            assert_eq!(
                written["lines"][0]["debit"],
                json!({
                    "accountTitleId": "expense_supplies",
                    "accountTitleName": null,
                    "amount": amount,
                    "taxCategory": "taxable8",
                }),
                "{tool}"
            );
            let stored = answer(&call(&ledger, "get_transaction", key.clone()).await);
            assert_eq!(stored["revision"], json!(revision), "{tool}");
        }
    }

    #[tokio::test]
    async fn keeps_the_names_it_could_read_after_a_write() {
        let ledger = ledger();
        let partner = call(
            &ledger,
            "create_partner",
            json!({ "tenantId": TENANT_A, "name": "山田商店" }),
        )
        .await;
        let partner_id = answer(&partner)["id"].clone();
        let mut arguments = supplies(1_000);
        arguments["partnerIds"] = json!([partner_id]);
        let failing = ledger.failing_after(
            2,
            StorageError {
                message: "throttled".to_owned(),
            },
        );

        let recorded = answer(&call(&failing, "record_transaction", arguments).await);

        assert_eq!(
            recorded["lines"][0]["debit"]["accountTitleName"],
            json!("消耗品費")
        );
        assert_eq!(
            recorded["partners"],
            json!([{ "id": partner_id, "name": null }])
        );
    }

    #[tokio::test]
    async fn opens_the_books_only_for_the_kinds_of_names_it_shows() {
        let ledger = ledger();

        call(&ledger, "record_transaction", supplies(1_000)).await;

        assert_eq!(ledger.opened().len(), 2);
    }

    #[tokio::test]
    async fn answers_a_read_whose_names_cannot_be_read_as_a_read_failure() {
        let ledger = ledger();
        call(&ledger, "record_transaction", supplies(1_000)).await;
        let reads = [
            (
                "get_transaction",
                json!({ "tenantId": TENANT_A, "transactionId": ID }),
            ),
            ("list_transactions", json!({ "tenantId": TENANT_A })),
            (
                "get_general_ledger",
                json!({ "tenantId": TENANT_A, "year": 2026, "accountTitleId": "asset_cash" }),
            ),
        ];

        for (tool, arguments) in reads {
            let response = call(&failing_to_name(&ledger), tool, arguments).await;

            assert_eq!(
                error(&response),
                (
                    INTERNAL_ERROR,
                    "帳簿を読み込めませんでした。しばらくしてからもう一度お試しください。"
                ),
                "{tool}"
            );
        }
    }

    #[tokio::test]
    async fn names_the_supporting_documents_a_transaction_references() {
        let ledger = ledger();
        let document = uploaded(&ledger).await;
        let key = json!({ "tenantId": TENANT_A, "supportingDocumentId": document });
        call(&ledger, "register_supporting_document", key).await;
        let mut arguments = supplies(1_000);
        arguments["supportingDocumentIds"] = json!([document]);
        let mut correction = supplies(1_000);
        correction["baseRevision"] = json!(1);
        correction["supportingDocumentIds"] = json!(["d-9"]);

        let recorded = call(&ledger, "record_transaction", arguments).await;
        let unknown = call(&ledger, "update_transaction", correction).await;

        assert_eq!(
            answer(&recorded)["supportingDocuments"],
            json!([{ "id": document, "fileName": "領収書.pdf" }])
        );
        assert_eq!(refusal(&unknown), "証憑「d-9」はありません。");
    }

    #[tokio::test]
    async fn refuses_a_stale_revision_and_a_deleted_transaction_as_tool_errors() {
        let ledger = ledger();
        call(&ledger, "record_transaction", supplies(1_000)).await;
        let mut stale = supplies(1_200);
        stale["baseRevision"] = json!(1);
        call(&ledger, "update_transaction", stale.clone()).await;
        let delete =
            |base: u64| json!({ "tenantId": TENANT_A, "transactionId": ID, "baseRevision": base });

        let stale = call(&ledger, "update_transaction", stale).await;
        call(&ledger, "delete_transaction", delete(2)).await;
        let deleted = call(&ledger, "delete_transaction", delete(3)).await;

        assert_eq!(
            refusal(&stale),
            format!(
                "取引「{ID}」のリビジョン1は最新ではありません。最新のリビジョン2を確認してから、もう一度お試しください。"
            )
        );
        assert_eq!(
            refusal(&deleted),
            format!("取引「{ID}」は削除されているため、変更できません。")
        );
    }

    #[tokio::test]
    async fn gets_a_deleted_transaction_with_what_each_revision_did() {
        let ledger = ledger();
        call(&ledger, "record_transaction", supplies(1_000)).await;
        let key = json!({ "tenantId": TENANT_A, "transactionId": ID });
        let mut deletion = key.clone();
        deletion["baseRevision"] = json!(1);
        call(&ledger, "delete_transaction", deletion).await;

        let found = call(&ledger, "get_transaction", key).await;

        let found = answer(&found);
        assert_eq!(found["deleted"], json!(true));
        let revisions = found["revisions"].as_array().unwrap();
        let done: Vec<_> = revisions
            .iter()
            .map(|r| (&r["revision"], &r["action"], &r["recordedBy"]))
            .collect();
        assert_eq!(
            done,
            [
                (&json!(1), &json!("record"), &json!("u-1")),
                (&json!(2), &json!("delete"), &json!("u-1")),
            ]
        );
        assert_eq!(revisions[0]["lines"], found["lines"]);
        let at = revisions[1]["recordedAt"].as_str().unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(at).is_ok(), "{at}");
    }

    fn supplies_by_system() -> SystemTransaction {
        let amount = PositiveMonetaryAmount::new(MonetaryAmount::new(1_000).unwrap()).unwrap();
        let side = |id: &str| {
            record_transaction::side(id.parse().unwrap(), amount, TaxCategory::OutOfScope).unwrap()
        };
        let line = Line {
            sides: LineSides::Both {
                debit: side("expense_supplies"),
                credit: side("asset_cash"),
            },
            memo: String::new(),
        };
        let content = TransactionContent::new(
            date("2026-01-15").unwrap(),
            vec![line],
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        )
        .unwrap();
        SystemTransaction {
            id: transaction_id(ID.to_owned()).unwrap(),
            version: ConcurrencyVersion::UNVERSIONED,
            content,
        }
    }

    #[tokio::test]
    async fn shows_a_system_transaction_as_one_and_refuses_to_change_it_as_a_tool_error() {
        let ledger = ledger();
        ledger.put_system_transaction(&TenantId::new(TENANT_A).unwrap(), supplies_by_system());
        let key = json!({ "tenantId": TENANT_A, "transactionId": ID });
        let mut correction = supplies(1_200);
        correction["baseRevision"] = json!(1);
        let mut deletion = key.clone();
        deletion["baseRevision"] = json!(1);

        let updated = call(&ledger, "update_transaction", correction).await;
        let deleted = call(&ledger, "delete_transaction", deletion).await;
        let mut found = answer(&call(&ledger, "get_transaction", key).await);
        let tenant = json!({ "tenantId": TENANT_A });
        let listed = answer(&call(&ledger, "list_transactions", tenant).await);

        let message =
            format!("取引「{ID}」はシステムが自動で作成した取引のため、変更も削除もできません。");
        assert_eq!(refusal(&updated), message);
        assert_eq!(refusal(&deleted), message);
        assert_eq!(
            (&found["id"], &found["system"], &found["deleted"]),
            (&json!(ID), &json!(true), &json!(false))
        );
        assert_eq!(
            found["lines"][0]["debit"]["accountTitleName"],
            json!("消耗品費")
        );
        assert_eq!(found["revisions"], json!([]));
        found.as_object_mut().unwrap().remove("revisions");
        assert_eq!(listed["transactions"], json!([found]));
    }

    #[tokio::test]
    async fn names_an_account_title_the_tenant_deleted_since() {
        let ledger = ledger();
        let added = call(
            &ledger,
            "add_account_title",
            json!({
                "tenantId": TENANT_A,
                "category": "expense",
                "name": "書籍代",
                "line": "otherExpenses",
                "defaultTaxCategory": "taxable10",
            }),
        )
        .await;
        let account_title_id = answer(&added)["id"].clone();
        let mut arguments = supplies(1_000);
        arguments["lines"][0]["debit"]["accountTitleId"] = account_title_id.clone();
        answer(&call(&ledger, "record_transaction", arguments).await);
        let key = json!({ "tenantId": TENANT_A, "transactionId": ID });
        let mut deletion = key.clone();
        deletion["baseRevision"] = json!(1);
        answer(&call(&ledger, "delete_transaction", deletion).await);
        let own = json!({ "tenantId": TENANT_A, "accountTitleId": account_title_id });
        answer(&call(&ledger, "delete_account_title", own).await);

        let found = answer(&call(&ledger, "get_transaction", key).await);

        assert_eq!(
            found["revisions"][0]["lines"][0]["debit"]["accountTitleName"],
            json!("書籍代")
        );
    }

    #[tokio::test]
    async fn refuses_a_transaction_the_tenant_lacks_as_a_tool_error() {
        let ledger = ledger();

        let missing = call(
            &ledger,
            "get_transaction",
            json!({ "tenantId": TENANT_A, "transactionId": ID }),
        )
        .await;

        assert_eq!(refusal(&missing), format!("取引「{ID}」はありません。"));
    }

    #[tokio::test]
    async fn lists_a_page_and_continues_it_from_its_cursor() {
        let ledger = ledger();
        let ids = [
            "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c01",
            "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c02",
        ];
        for id in ids {
            let mut arguments = supplies(1_000);
            arguments["transactionId"] = json!(id);
            call(&ledger, "record_transaction", arguments).await;
        }
        let page = |cursor: Value| json!({ "tenantId": TENANT_A, "from": "2026-01-01", "accountTitleId": "asset_cash", "limit": 1, "cursor": cursor });

        let first = call(&ledger, "list_transactions", page(Value::Null)).await;
        let first = answer(&first);
        let second = call(
            &ledger,
            "list_transactions",
            page(first["nextCursor"].clone()),
        )
        .await;
        let second = answer(&second);

        assert_eq!(first["transactions"][0]["id"], json!(ids[0]));
        assert_eq!(first["nextCursor"], json!(format!("2026-01-15#{}", ids[0])));
        assert_eq!(second["transactions"][0]["id"], json!(ids[1]));
        assert_eq!(
            second["transactions"][0]["lines"][0]["memo"],
            json!("コピー用紙")
        );
        assert_eq!(second["nextCursor"], Value::Null);
    }

    #[tokio::test]
    async fn refuses_a_member_of_another_tenant_listing_as_a_tool_error() {
        let ledger = ledger();

        let listed = call(
            &ledger,
            "list_transactions",
            json!({ "tenantId": TENANT_B }),
        )
        .await;

        assert_eq!(
            refusal(&listed),
            format!("テナント「{TENANT_B}」のメンバーではありません。")
        );
    }

    #[tokio::test]
    async fn refuses_a_limit_or_a_cursor_it_cannot_take_as_invalid_params() {
        let ledger = ledger();
        let cases = [
            (
                json!({ "tenantId": TENANT_A, "limit": 201 }),
                "limit「201」は1以上200以下で指定してください。",
            ),
            (
                json!({ "tenantId": TENANT_A, "cursor": "next" }),
                "cursor「next」は読み取れません。前のページの nextCursor をそのまま指定してください。",
            ),
        ];

        for (arguments, message) in cases {
            let response = call(&ledger, "list_transactions", arguments).await;
            assert_eq!(error(&response), (INVALID_PARAMS, message));
        }
    }

    #[tokio::test]
    async fn refuses_a_base_revision_below_one_as_invalid_params() {
        let ledger = ledger();

        let response = call(
            &ledger,
            "delete_transaction",
            json!({ "tenantId": TENANT_A, "transactionId": ID, "baseRevision": 0 }),
        )
        .await;

        assert_eq!(
            error(&response),
            (
                INVALID_PARAMS,
                "baseRevision は1以上の整数で指定してください。"
            )
        );
    }

    #[tokio::test]
    async fn refuses_arguments_it_cannot_parse_as_invalid_params() {
        let ledger = ledger();
        let with = |pointer: &str, value: Value| {
            let mut arguments = supplies(1_000);
            *arguments.pointer_mut(pointer).unwrap() = value;
            arguments
        };
        let cases = [
            (
                with("/transactionId", json!("0192F5C4-8A3E-7B21-9C4D-5E6F7A8B9C0D")),
                "取引ID「0192F5C4-8A3E-7B21-9C4D-5E6F7A8B9C0D」は小文字のUUID（例: 0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d）で指定してください。".to_owned(),
            ),
            (
                with("/date", json!("2026/01/15")),
                "日付「2026/01/15」は YYYY-MM-DD の形式で指定してください。".to_owned(),
            ),
            (
                with("/lines/0", json!({ "memo": "空" })),
                "1行目に借方 (debit) か貸方 (credit) を指定してください。".to_owned(),
            ),
            (
                with("/lines/0/debit/amount", json!(0)),
                format!("金額「0」は1以上{MAX_SAFE_YEN}以下の整数（円）で指定してください。"),
            ),
            (
                with("/lines/0/debit/taxCategory", json!("taxable5")),
                "消費税区分に「taxable5」は指定できません。taxable10、taxable8、nonTaxable、taxExempt、outOfScope のいずれかを指定してください。".to_owned(),
            ),
            (
                with("/lines/0/credit/accountTitleId", json!("cash")),
                "勘定科目ID「cash」の形式が正しくありません。".to_owned(),
            ),
        ];

        for (arguments, message) in cases {
            let response = call(&ledger, "record_transaction", arguments).await;
            assert_eq!(error(&response), (INVALID_PARAMS, message.as_str()));
        }
    }
}
