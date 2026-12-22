//! The business shares of a fiscal year (家事按分): one item per expense
//! account title, at sort key `BS#<fiscal year ID>#<account title ID>`,
//! holding `business_share` (number, a percent from 0 to 100).
//!
//! Setting a share puts its item in one `TransactWriteItems` with a condition
//! check of the fiscal year on [`crate::fiscal_years::UNCHANGED`] as read
//! open, so no share changes once the year is closed. Each share is its own
//! item, so members setting the shares of different account titles never
//! contend, and setting a share again replaces it. A share is never removed:
//! 100 apportions nothing.

use application::ports::{StorageError, UpdateError};
use aws_sdk_dynamodb::error::BuildError;
use aws_sdk_dynamodb::types::{AttributeValue, Put, TransactWriteItem};
use domain::fiscal_year::OpenFiscalYear;
use domain::household_apportionment::{BusinessShare, BusinessShares};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId};

use crate::item::{Item, malformed, number, string};
use crate::own::condition_failed;
use crate::{DynamoDbBooks, storage_error};

/// The prefix of the sort keys of every business share of `year`.
fn prefix(year: &FiscalYearId) -> String {
    format!("BS#{}#", year.as_str())
}

fn share(
    item: &Item,
    year: &FiscalYearId,
) -> Result<(ExpenseAccountTitleId, BusinessShare), StorageError> {
    let id = string(item, "sk")?
        .strip_prefix(&prefix(year))
        .and_then(|id| match id.parse() {
            Ok(AccountTitleId::Expense(id)) => Some(id),
            _ => None,
        })
        .ok_or_else(|| malformed(item, "the sort key holds no expense account title ID"))?;
    let share = BusinessShare::new(number(item, "business_share")?)
        .map_err(|_| malformed(item, "the business share is over 100"))?;
    Ok((id, share))
}

impl DynamoDbBooks {
    pub(crate) async fn shares(&self, year: &FiscalYearId) -> Result<BusinessShares, StorageError> {
        let items = self.query(&prefix(year)).await?;
        items.iter().map(|item| share(item, year)).collect()
    }

    pub(crate) async fn put_share(
        &self,
        year: &OpenFiscalYear,
        account_title_id: &ExpenseAccountTitleId,
        share: BusinessShare,
    ) -> Result<(), UpdateError> {
        let actions = || -> Result<Vec<TransactWriteItem>, BuildError> {
            let id = AccountTitleId::Expense(account_title_id.clone());
            let mut item = self.key(format!("{}{id}", prefix(year.id())));
            item.insert(
                "business_share".to_owned(),
                AttributeValue::N(share.percent().to_string()),
            );
            let put = Put::builder()
                .table_name(&self.table_name)
                .set_item(Some(item))
                .build()?;
            Ok(vec![
                TransactWriteItem::builder().put(put).build(),
                self.year_unchanged(year)?,
            ])
        };
        let actions = actions().map_err(|error| UpdateError::Storage(storage_error(error)))?;
        self.transact(actions).await.map_err(|error| {
            if condition_failed(&error, 1) {
                UpdateError::Conflict
            } else {
                UpdateError::Storage(storage_error(error))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use application::ports::Books;
    use aws_sdk_dynamodb::operation::query::QueryOutput;
    use aws_smithy_mocks::mock;
    use domain::fiscal_year::ConsumptionTaxMethod;

    use super::*;
    use crate::tests::{
        TENANT_A, Transactions, books, canceled, committed, key, transact, year, year_id,
    };

    fn rent() -> ExpenseAccountTitleId {
        let Ok(AccountTitleId::Expense(id)) = "expense_rent".parse() else {
            unreachable!()
        };
        id
    }

    fn share_item(sk: &str, percent: &str) -> Item {
        let mut item = key(sk);
        item.insert(
            "business_share".to_owned(),
            AttributeValue::N(percent.to_owned()),
        );
        item
    }

    #[tokio::test]
    async fn puts_a_share_only_while_the_year_is_unchanged_since_it_was_read_open() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(&["None", "ConditionalCheckFailed"])),
        ])
        .await;
        let year = year(2026, ConsumptionTaxMethod::General);
        let share = BusinessShare::new(60).unwrap();

        let set = books.set_business_share(&year, &rent(), share).await;
        let closed = books.set_business_share(&year, &rent(), share).await;

        assert_eq!(set, Ok(()));
        assert_eq!(closed, Err(UpdateError::Conflict));
        let sent = sent.lock().unwrap();
        let [put, check] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let put = put.put().unwrap();
        assert_eq!(
            put.item(),
            &share_item("BS#00000000-0000-4000-8000-000000002026#expense_rent", "60")
        );
        assert_eq!(put.condition_expression(), None);
        let check = check.condition_check().unwrap();
        assert_eq!(check.key(), &key("FY#00000000-0000-4000-8000-000000002026"));
        assert_eq!(
            check.condition_expression(),
            "size(closing_records) = :count AND consumption_tax_method = :method"
        );
    }

    #[tokio::test]
    async fn reads_every_share_of_the_year_by_its_prefix() {
        let items = vec![
            share_item("BS#00000000-0000-4000-8000-000000002026#expense_rent", "60"),
            share_item("BS#00000000-0000-4000-8000-000000002026#expense_u", "0"),
        ];
        let books = books(&[&mock!(aws_sdk_dynamodb::Client::query)
            .match_requests(|req| {
                req.expression_attribute_values()
                    == Some(&Item::from([
                        (
                            ":tenant_id".to_owned(),
                            AttributeValue::S(TENANT_A.to_owned()),
                        ),
                        (
                            ":prefix".to_owned(),
                            AttributeValue::S(
                                "BS#00000000-0000-4000-8000-000000002026#".to_owned(),
                            ),
                        ),
                    ]))
            })
            .then_output(move || {
                QueryOutput::builder()
                    .set_items(Some(items.clone()))
                    .build()
            })])
        .await;

        let shares = books.business_shares(&year_id(2026)).await;

        let own = ExpenseAccountTitleId::new(domain::ids::AccountTitleIdSuffix::new("u").unwrap());
        assert_eq!(
            shares,
            Ok(BusinessShares::from([
                (rent(), BusinessShare::new(60).unwrap()),
                (own, BusinessShare::new(0).unwrap()),
            ]))
        );
    }

    #[test]
    fn refuses_a_share_that_is_not_an_expenses_or_over_one_hundred() {
        let year = year_id(2026);
        for (sk, percent) in [
            ("BS#00000000-0000-4000-8000-000000002026#asset_cash", "50"),
            (
                "BS#00000000-0000-4000-8000-000000002026#expense_rent",
                "101",
            ),
        ] {
            assert!(share(&share_item(sk, percent), &year).is_err(), "{sk}");
        }
    }
}
