//! The fixed asset register (固定資産台帳).
//!
//! An asset's item, at sort key `FA#<fixed asset ID>`, holds:
//!
//! - `name` (string).
//! - `account_title_id` (string), the `asset_…` account title it is booked on.
//! - `acquired_on` and `in_service_on` (strings), `YYYY-MM-DD`.
//! - `cost` (number of yen, positive).
//! - `method` (string), the spelling of its depreciation method.
//! - `useful_life` (number of years), only for `straightLine` and
//!   `decliningBalance`.
//! - `business_share` (number), a percent from 0 to 100.
//! - `disposed_on` (string), `YYYY-MM-DD`, absent until it is disposed of.
//! - `deleted` (boolean). A deleted asset is never read again.
//!
//! The register's item, at sort key `FAREG`, holds `version` (number): how
//! many writes the register has had. A read gets it before the assets, and
//! every write is one `TransactWriteItems` of these actions, in this order:
//!
//! 1. A put of the register's item with `version` one more, conditioned on
//!    `attribute_not_exists(sk)` for the first write and on `version = :base`,
//!    the version the write was computed from, after it. Writes to the
//!    register never interleave, so a write's checks across the whole
//!    register, such as the 少額減価償却資産 cap, hold when it lands.
//! 2. A put of the asset's item.
//! 3. A condition check of each open fiscal year whose depreciation the write
//!    changes, on [`crate::fiscal_years::UNCHANGED`] as read open.

use application::ports::{FixedAssetRegister, FixedAssetWrite, StorageError, UpdateError};
use aws_sdk_dynamodb::error::BuildError;
use aws_sdk_dynamodb::types::{AttributeValue, Put, TransactWriteItem};
use chrono::NaiveDate;
use domain::fixed_asset::{DepreciationMethod, FixedAsset, MethodKind, UsefulLife};
use domain::household_apportionment::BusinessShare;
use domain::ids::{AccountTitleId, FixedAssetId};
use domain::money::{MonetaryAmount, PositiveMonetaryAmount};

use crate::item::{Item, malformed, number, s, string};
use crate::own::{condition_failed, deleted, name};
use crate::{DynamoDbBooks, storage_error};

const PREFIX: &str = "FA#";
const REGISTER: &str = "FAREG";

impl DynamoDbBooks {
    pub(crate) async fn register(&self) -> Result<FixedAssetRegister, StorageError> {
        // The version first: a write landing between the two reads then makes
        // the next write stale instead of going unseen.
        let version = match self.get(REGISTER.to_owned()).await? {
            Some(item) => number(&item, "version")?,
            None => 0,
        };
        let mut assets = Vec::new();
        for item in self.query(PREFIX).await? {
            if !deleted(&item)? {
                assets.push(asset(&item)?);
            }
        }
        Ok(FixedAssetRegister { version, assets })
    }

    pub(crate) async fn write_register(&self, write: &FixedAssetWrite) -> Result<(), UpdateError> {
        let actions = || -> Result<Vec<TransactWriteItem>, BuildError> {
            let mut register = self.key(REGISTER.to_owned());
            let next = AttributeValue::N((write.based_on + 1).to_string());
            register.insert("version".to_owned(), next);
            let register = Put::builder()
                .table_name(&self.table_name)
                .set_item(Some(register));
            let register = match write.based_on {
                0 => register.condition_expression("attribute_not_exists(sk)"),
                base => register
                    .condition_expression("version = :base")
                    .expression_attribute_values(":base", AttributeValue::N(base.to_string())),
            };
            let mut item = self.key(format!("{PREFIX}{}", write.asset.id.as_str()));
            item.extend(attributes(&write.asset, write.deleted));
            let asset = Put::builder()
                .table_name(&self.table_name)
                .set_item(Some(item))
                .build()?;
            let mut actions = vec![
                TransactWriteItem::builder().put(register.build()?).build(),
                TransactWriteItem::builder().put(asset).build(),
            ];
            for year in &write.years {
                actions.push(self.year_unchanged(year)?);
            }
            Ok(actions)
        };
        let actions = actions().map_err(|error| UpdateError::Storage(storage_error(error)))?;
        let count = actions.len();
        self.transact(actions).await.map_err(|error| {
            if (0..count).any(|index| condition_failed(&error, index)) {
                UpdateError::Conflict
            } else {
                UpdateError::Storage(storage_error(error))
            }
        })
    }
}

fn attributes(asset: &FixedAsset, deleted: bool) -> Item {
    let account_title_id = AccountTitleId::Asset(asset.account_title_id.clone());
    let number = |value: i64| AttributeValue::N(value.to_string());
    let mut item: Item = [
        ("name", s(asset.name.as_str())),
        ("account_title_id", s(account_title_id.to_string())),
        ("acquired_on", s(asset.acquired_on.to_string())),
        ("in_service_on", s(asset.in_service_on.to_string())),
        ("cost", number(asset.cost.value())),
        ("method", s(asset.method.kind().spelling())),
        (
            "business_share",
            number(asset.business_share.percent().into()),
        ),
        ("deleted", AttributeValue::Bool(deleted)),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect();
    if let Some(life) = asset.method.useful_life() {
        item.insert("useful_life".to_owned(), number(life.years().into()));
    }
    if let Some(disposed_on) = asset.disposed_on {
        item.insert("disposed_on".to_owned(), s(disposed_on.to_string()));
    }
    item
}

fn asset(item: &Item) -> Result<FixedAsset, StorageError> {
    let id = string(item, "sk")?
        .strip_prefix(PREFIX)
        .and_then(|id| FixedAssetId::new(id).ok())
        .ok_or_else(|| malformed(item, "the sort key holds no fixed asset ID"))?;
    let day = |name| -> Result<NaiveDate, StorageError> {
        string(item, name)?
            .parse()
            .map_err(|_| malformed(item, &format!("{name} is not YYYY-MM-DD")))
    };
    let Ok(AccountTitleId::Asset(account_title_id)) = string(item, "account_title_id")?.parse()
    else {
        return Err(malformed(item, "the account title is no asset"));
    };
    let cost = MonetaryAmount::new(number(item, "cost")?)
        .ok()
        .and_then(|cost| PositiveMonetaryAmount::new(cost).ok())
        .ok_or_else(|| malformed(item, "the cost is not a positive amount"))?;
    let kind = MethodKind::from_spelling(string(item, "method")?)
        .ok_or_else(|| malformed(item, "unknown depreciation method"))?;
    let useful_life = match item.get("useful_life") {
        None => None,
        Some(_) => Some(
            UsefulLife::new(number(item, "useful_life")?)
                .map_err(|_| malformed(item, "the useful life is out of range"))?,
        ),
    };
    let method = DepreciationMethod::new(kind, useful_life)
        .map_err(|_| malformed(item, "the useful life does not fit the method"))?;
    let business_share = BusinessShare::new(number(item, "business_share")?)
        .map_err(|_| malformed(item, "the business share is over 100"))?;
    let disposed_on = match item.get("disposed_on") {
        None => None,
        Some(_) => Some(day("disposed_on")?),
    };
    Ok(FixedAsset {
        id,
        name: name(item)?,
        account_title_id,
        acquired_on: day("acquired_on")?,
        in_service_on: day("in_service_on")?,
        cost,
        method,
        business_share,
        disposed_on,
    })
}

#[cfg(test)]
mod tests {
    use application::ports::Books;
    use aws_sdk_dynamodb::operation::get_item::GetItemOutput;
    use aws_sdk_dynamodb::operation::query::QueryOutput;
    use aws_smithy_mocks::mock;
    use domain::fiscal_year::ConsumptionTaxMethod;
    use domain::name::Name;

    use super::*;
    use crate::tests::{Transactions, books, canceled, committed, key, transact, year};

    const ID: &str = "00000000-0000-4000-8000-00000000fa01";

    fn machine() -> FixedAsset {
        let Ok(AccountTitleId::Asset(account_title_id)) = "asset_machinery".parse() else {
            unreachable!()
        };
        FixedAsset {
            id: FixedAssetId::new(ID).unwrap(),
            name: Name::new("旋盤").unwrap(),
            account_title_id,
            acquired_on: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
            in_service_on: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(600_000).unwrap()).unwrap(),
            method: DepreciationMethod::DecliningBalance(UsefulLife::new(4).unwrap()),
            business_share: BusinessShare::new(80).unwrap(),
            disposed_on: None,
        }
    }

    /// The item of [`machine`], disposed of on 2027-06-30 and deleted as
    /// given.
    fn machine_item(deleted: bool) -> Item {
        let mut item = key(&format!("FA#{ID}"));
        let n = |value: &str| AttributeValue::N(value.to_owned());
        item.extend([
            ("name".to_owned(), s("旋盤")),
            ("account_title_id".to_owned(), s("asset_machinery")),
            ("acquired_on".to_owned(), s("2026-03-01")),
            ("in_service_on".to_owned(), s("2026-04-01")),
            ("cost".to_owned(), n("600000")),
            ("method".to_owned(), s("decliningBalance")),
            ("useful_life".to_owned(), n("4")),
            ("business_share".to_owned(), n("80")),
            ("disposed_on".to_owned(), s("2027-06-30")),
            ("deleted".to_owned(), AttributeValue::Bool(deleted)),
        ]);
        item
    }

    fn disposed() -> FixedAsset {
        FixedAsset {
            disposed_on: NaiveDate::from_ymd_opt(2027, 6, 30),
            ..machine()
        }
    }

    #[tokio::test]
    async fn puts_the_asset_and_the_next_register_version_in_one_transaction() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(&["ConditionalCheckFailed", "None", "None"])),
        ])
        .await;
        let first = FixedAssetWrite {
            based_on: 0,
            asset: machine(),
            deleted: false,
            years: Vec::new(),
        };
        let second = FixedAssetWrite {
            based_on: 4,
            asset: disposed(),
            deleted: true,
            years: vec![year(2027, ConsumptionTaxMethod::General)],
        };

        assert_eq!(books.write_fixed_asset(&first).await, Ok(()));
        assert_eq!(books.write_fixed_asset(&second).await, Ok(()));
        assert_eq!(
            books.write_fixed_asset(&second).await,
            Err(UpdateError::Conflict)
        );
        let sent = sent.lock().unwrap();
        let [register, asset] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let (register, asset) = (register.put().unwrap(), asset.put().unwrap());
        let mut item = machine_item(false);
        item.remove("disposed_on");
        assert_eq!(asset.item(), &item);
        assert_eq!(asset.condition_expression(), None);
        let mut version = key("FAREG");
        version.insert("version".to_owned(), AttributeValue::N("1".to_owned()));
        assert_eq!(register.item(), &version);
        assert_eq!(
            register.condition_expression(),
            Some("attribute_not_exists(sk)")
        );
        let [register, asset, check] = sent[1].as_slice() else {
            panic!("{:?}", sent[1]);
        };
        let register = register.put().unwrap();
        assert_eq!(
            register.item()["version"],
            AttributeValue::N("5".to_owned())
        );
        assert_eq!(register.condition_expression(), Some("version = :base"));
        assert_eq!(
            register.expression_attribute_values().unwrap()[":base"],
            AttributeValue::N("4".to_owned())
        );
        assert_eq!(asset.put().unwrap().item(), &machine_item(true));
        assert_eq!(
            check.condition_check().unwrap().key(),
            &key("FY#00000000-0000-4000-8000-000000002027")
        );
    }

    #[tokio::test]
    async fn reads_the_register_version_and_then_every_asset_that_is_not_deleted() {
        let mut other = machine_item(true);
        other.insert(
            "sk".to_owned(),
            s("FA#00000000-0000-4000-8000-00000000fa02"),
        );
        let items = vec![machine_item(false), other];
        let get = |version: Option<&'static str>| {
            mock!(aws_sdk_dynamodb::Client::get_item)
                .match_requests(|req| req.key() == Some(&key("FAREG")))
                .then_output(move || {
                    let item = version.map(|version| {
                        let mut item = key("FAREG");
                        item.insert("version".to_owned(), AttributeValue::N(version.to_owned()));
                        item
                    });
                    GetItemOutput::builder().set_item(item).build()
                })
        };
        let query = |items: Vec<Item>| {
            mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(|req| {
                    req.expression_attribute_values().unwrap()[":prefix"] == s("FA#")
                })
                .then_output(move || {
                    QueryOutput::builder()
                        .set_items(Some(items.clone()))
                        .build()
                })
        };
        let books = books(&[
            &get(Some("7")),
            &query(items),
            &get(None),
            &query(Vec::new()),
        ])
        .await;

        let register = books.fixed_assets().await;
        let empty = books.fixed_assets().await;

        assert_eq!(
            register,
            Ok(FixedAssetRegister {
                version: 7,
                assets: vec![disposed()],
            })
        );
        assert_eq!(empty, Ok(FixedAssetRegister::default()));
    }

    #[test]
    fn refuses_an_item_this_adapter_could_not_have_written() {
        let mut without_life = machine_item(false);
        without_life.remove("useful_life");
        let mut life_unused = machine_item(false);
        life_unused.insert("method".to_owned(), s("lumpSum"));
        let mut cash = machine_item(false);
        cash.insert("account_title_id".to_owned(), s("expense_depreciation"));

        for item in [without_life, life_unused, cash] {
            assert!(asset(&item).is_err(), "{item:?}");
        }
        assert_eq!(asset(&machine_item(false)), Ok(disposed()));
    }
}
