use application::ports::{
    FixedAssetRegister, FixedAssetRegisterWrite, FixedAssetWrite, StorageError, WriteError,
};
use aws_sdk_dynamodb::error::BuildError;
use aws_sdk_dynamodb::types::{AttributeValue, Put, TransactWriteItem};
use chrono::NaiveDate;
use domain::fixed_asset::{
    BusinessShare, DepreciationMethod, FixedAsset, FixedAssetContent, FixedAssetKind,
    KindAndMethod, MethodKind, UsefulLife,
};
use domain::ids::{AccountTitleId, FixedAssetId};
use domain::money::{MonetaryAmount, PositiveMonetaryAmount};
use domain::transaction::SystemTransactionSource;

use crate::DynamoDbBooks;
use crate::item::{Item, malformed, number, s, string};
use crate::own::{deleted, name};
use crate::transactions::{Action, SystemChange};

const PREFIX: &str = "FA#";
const REGISTER_VERSION: &str = "FAREG";

impl DynamoDbBooks {
    pub(crate) async fn register(&self) -> Result<FixedAssetRegister, StorageError> {
        // The version first: a write landing between the two reads then makes
        // the next write stale instead of going unseen.
        let version = match self.get(REGISTER_VERSION.to_owned()).await? {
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

    pub(crate) async fn write_register(
        &self,
        write: &FixedAssetRegisterWrite,
    ) -> Result<(), WriteError> {
        let source = SystemTransactionSource::Depreciation;
        let mut changes = Vec::new();
        for entry in &write.depreciation_entries {
            let change = self
                .system_change(entry.year.id(), &source, entry.content.as_ref())
                .await
                .map_err(WriteError::Storage)?;
            changes.extend(change);
        }
        self.apply(self.register_actions(write, &changes)).await
    }

    fn register_actions(
        &self,
        write: &FixedAssetRegisterWrite,
        changes: &[SystemChange],
    ) -> Result<Vec<Action>, BuildError> {
        let mut actions = vec![self.next_register_version(write.based_on_version)?];
        if let Some(FixedAssetWrite { asset, deleted }) = &write.changed_asset {
            let mut item = self.key(format!("{PREFIX}{}", asset.id().as_str()));
            item.extend(attributes(asset.content(), *deleted));
            let put = Put::builder()
                .table_name(&self.table_name)
                .set_item(Some(item))
                .build()?;
            actions.push((TransactWriteItem::builder().put(put).build(), None));
        }
        let entries = write.depreciation_entries.iter();
        let years: Vec<_> = entries.map(|entry| entry.year.clone()).collect();
        actions.extend(self.system_actions(&years, changes)?);
        Ok(actions)
    }

    /// Moves the register on from version `base`, if it is still at it.
    pub(crate) fn next_register_version(&self, base: u64) -> Result<Action, BuildError> {
        let mut version = self.key(REGISTER_VERSION.to_owned());
        let next = AttributeValue::N((base + 1).to_string());
        version.insert("version".to_owned(), next);
        let version = Put::builder()
            .table_name(&self.table_name)
            .set_item(Some(version));
        let version = match base {
            0 => version.condition_expression("attribute_not_exists(sk)"),
            base => version
                .condition_expression("version = :base")
                .expression_attribute_values(":base", AttributeValue::N(base.to_string())),
        };
        Ok((
            TransactWriteItem::builder().put(version.build()?).build(),
            Some(WriteError::Conflict),
        ))
    }
}

fn attributes(asset: &FixedAssetContent, deleted: bool) -> Item {
    let account_title_id = AccountTitleId::Asset(asset.account_title_id.clone());
    let number = |value: i64| AttributeValue::N(value.to_string());
    let mut item: Item = [
        ("name", s(asset.name.as_str())),
        ("kind", s(asset.kind_and_method.kind().spelling())),
        ("account_title_id", s(account_title_id.to_string())),
        ("acquired_on", s(asset.acquired_on.to_string())),
        ("in_service_on", s(asset.in_service_on.to_string())),
        ("cost", number(asset.cost.value())),
        ("method", s(asset.method().kind().spelling())),
        (
            "business_share",
            number(asset.business_share.percent().into()),
        ),
        ("deleted", AttributeValue::Bool(deleted)),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect();
    if let Some(life) = asset.method().useful_life() {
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
    let kind = FixedAssetKind::from_spelling(string(item, "kind")?)
        .ok_or_else(|| malformed(item, "unknown fixed asset kind"))?;
    let method_kind = MethodKind::from_spelling(string(item, "method")?)
        .ok_or_else(|| malformed(item, "unknown depreciation method"))?;
    let useful_life = match item.get("useful_life") {
        None => None,
        Some(_) => Some(
            UsefulLife::new(number(item, "useful_life")?)
                .map_err(|_| malformed(item, "the useful life is out of range"))?,
        ),
    };
    let method = DepreciationMethod::new(method_kind, useful_life)
        .map_err(|_| malformed(item, "the useful life does not fit the method"))?;
    let kind_and_method = KindAndMethod::new(kind, method)
        .map_err(|_| malformed(item, "the method does not fit the kind"))?;
    let business_share = BusinessShare::new(number(item, "business_share")?)
        .map_err(|_| malformed(item, "the business share is over 100"))?;
    let disposed_on = match item.get("disposed_on") {
        None => None,
        Some(_) => Some(day("disposed_on")?),
    };
    let content = FixedAssetContent {
        name: name(item)?,
        kind_and_method,
        account_title_id,
        acquired_on: day("acquired_on")?,
        in_service_on: day("in_service_on")?,
        cost,
        business_share,
        disposed_on,
    };
    FixedAsset::new(id, content).map_err(|_| malformed(item, "the rules do not allow the asset"))
}

#[cfg(test)]
mod tests {
    use application::ports::{Books, DepreciationEntry, FiscalYearCreation};
    use aws_sdk_dynamodb::operation::get_item::GetItemOutput;
    use aws_sdk_dynamodb::operation::query::QueryOutput;
    use aws_smithy_mocks::{Rule, mock};
    use domain::fiscal_year::ConsumptionTaxMethod;
    use domain::fixed_asset::{
        Depreciation, IntangibleDepreciationMethod, TangibleKind, depreciation_entry,
        depreciation_rows,
    };
    use domain::ids::{AccountTitleIdSuffix, AssetAccountTitleId, FiscalYearId};
    use domain::name::Name;

    use super::*;
    use crate::tests::{Transactions, books, canceled, committed, key, transact, year};

    const ID: &str = "00000000-0000-4000-8000-00000000fa01";

    fn machine(disposed_on: Option<NaiveDate>) -> FixedAsset {
        let Ok(AccountTitleId::Asset(account_title_id)) = "asset_machinery".parse() else {
            unreachable!()
        };
        let content = FixedAssetContent {
            name: Name::new("旋盤").unwrap(),
            kind_and_method: KindAndMethod::Tangible(
                TangibleKind::Equipment,
                DepreciationMethod::DecliningBalance(UsefulLife::new(4).unwrap()),
            ),
            account_title_id,
            acquired_on: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
            in_service_on: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(600_000).unwrap()).unwrap(),
            business_share: BusinessShare::new(80).unwrap(),
            disposed_on,
        };
        FixedAsset::new(FixedAssetId::new(ID).unwrap(), content).unwrap()
    }

    fn disposed_machine_item(deleted: bool) -> Item {
        let mut item = key(&format!("FA#{ID}"));
        let n = |value: &str| AttributeValue::N(value.to_owned());
        item.extend([
            ("name".to_owned(), s("旋盤")),
            ("kind".to_owned(), s("equipment")),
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
        machine(NaiveDate::from_ymd_opt(2027, 6, 30))
    }

    const SOFTWARE: &str = "asset_software-1";

    fn software(amount: i64) -> Vec<Depreciation> {
        let content = FixedAssetContent {
            account_title_id: AssetAccountTitleId::new(
                AccountTitleIdSuffix::new("software-1").unwrap(),
            ),
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(amount * 5).unwrap()).unwrap(),
            kind_and_method: KindAndMethod::Intangible(IntangibleDepreciationMethod::StraightLine(
                UsefulLife::new(5).unwrap(),
            )),
            business_share: BusinessShare::new(100).unwrap(),
            acquired_on: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            in_service_on: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            ..machine(None).content().clone()
        };
        let asset = FixedAsset::new(FixedAssetId::new(ID).unwrap(), content).unwrap();
        depreciation_rows(&[asset], FiscalYearId::new(2026))
    }

    fn entry(id: i32, amount: Option<i64>) -> DepreciationEntry {
        DepreciationEntry {
            year: year(id, ConsumptionTaxMethod::General),
            content: amount.and_then(|amount| {
                depreciation_entry(FiscalYearId::new(id), &software(amount)).unwrap()
            }),
        }
    }

    fn nothing_booked() -> Rule {
        mock!(aws_sdk_dynamodb::Client::get_item)
            .match_requests(|req| {
                let AttributeValue::S(sk) = &req.key().unwrap()["sk"] else {
                    return false;
                };
                sk.starts_with("TX#")
            })
            .then_output(|| GetItemOutput::builder().build())
    }

    fn keys(actions: &[TransactWriteItem]) -> Vec<String> {
        let sk = |action: &TransactWriteItem| {
            let item = match (action.put(), action.update(), action.condition_check()) {
                (Some(put), _, _) => put.item(),
                (_, Some(update), _) => update.key(),
                (_, _, Some(check)) => check.key(),
                _ => unreachable!("{action:?}"),
            };
            item["sk"].as_s().unwrap().clone()
        };
        actions.iter().map(sk).collect()
    }

    #[tokio::test]
    async fn puts_the_asset_and_the_next_register_version_in_one_transaction() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &nothing_booked(),
            &transact(&sent).then_output(committed),
        ])
        .await;
        let first = FixedAssetRegisterWrite {
            based_on_version: 0,
            changed_asset: Some(FixedAssetWrite {
                asset: machine(None),
                deleted: false,
            }),
            depreciation_entries: Vec::new(),
        };
        let second = FixedAssetRegisterWrite {
            based_on_version: 4,
            changed_asset: Some(FixedAssetWrite {
                asset: disposed(),
                deleted: true,
            }),
            depreciation_entries: vec![entry(2027, None)],
        };

        assert_eq!(books.write_fixed_asset_register(&first).await, Ok(()));
        assert_eq!(books.write_fixed_asset_register(&second).await, Ok(()));

        let sent = sent.lock().unwrap();
        let [register, asset] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let (register, asset) = (register.put().unwrap(), asset.put().unwrap());
        let mut item = disposed_machine_item(false);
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
        assert_eq!(asset.put().unwrap().item(), &disposed_machine_item(true));
        assert_eq!(check.condition_check().unwrap().key(), &key("FY#2027"));
    }

    #[tokio::test]
    async fn books_every_years_entry_in_the_same_transaction_as_the_asset() {
        let sent = Transactions::default();
        let books = books(&[
            &nothing_booked(),
            &nothing_booked(),
            &transact(&sent).then_output(committed),
        ])
        .await;
        let write = FixedAssetRegisterWrite {
            based_on_version: 4,
            changed_asset: Some(FixedAssetWrite {
                asset: machine(None),
                deleted: false,
            }),
            depreciation_entries: vec![entry(2026, Some(1_000)), entry(2027, Some(2_000))],
        };

        assert_eq!(books.write_fixed_asset_register(&write).await, Ok(()));

        let sent = sent.lock().unwrap();
        let keys = keys(&sent[0]);
        assert_eq!(keys[..2], ["FAREG".to_owned(), format!("FA#{ID}")]);
        assert!(keys[2].starts_with("TX#") && keys[3].starts_with("TX#"));
        assert_ne!(keys[2], keys[3]);
        assert_eq!(
            keys[4..],
            [
                "FY#2026",
                "FY#2027",
                &format!("AT#{SOFTWARE}"),
                "MS#2026-12",
                "MS#2027-12"
            ]
        );
        let references = sent[0][6].update().unwrap();
        assert_eq!(
            references.expression_attribute_values().unwrap()[":delta"],
            AttributeValue::N("2".to_owned())
        );
    }

    #[tokio::test]
    async fn creates_a_year_with_its_entry_and_the_next_register_version() {
        let sent = Transactions::default();
        let books = books(&[&transact(&sent).then_output(committed)]).await;
        let creation = FiscalYearCreation {
            based_on_register_version: 4,
            depreciation_entry: entry(2027, Some(2_000)),
        };

        assert_eq!(books.create_fiscal_year(&creation).await, Ok(()));

        let sent = sent.lock().unwrap();
        let mut keys = keys(&sent[0]);
        assert!(keys.remove(2).starts_with("TX#"));
        assert_eq!(
            keys,
            ["FY#2027", "FAREG", &format!("AT#{SOFTWARE}"), "MS#2027-12"]
        );
        let register = sent[0][1].put().unwrap();
        assert_eq!(register.condition_expression(), Some("version = :base"));
        assert_eq!(
            register.item()["version"],
            AttributeValue::N("5".to_owned())
        );
    }

    #[tokio::test]
    async fn refuses_a_write_by_what_changed_since_it_was_read() {
        let write = FixedAssetRegisterWrite {
            based_on_version: 4,
            changed_asset: None,
            depreciation_entries: vec![entry(2026, Some(1_000))],
        };
        let id = SOFTWARE.parse().unwrap();
        let year_changed = WriteError::FiscalYearChanged(FiscalYearId::new(2026));
        let cases: [(&'static [&'static str], _); 5] = [
            (&["ConditionalCheckFailed"], WriteError::Conflict),
            (&["TransactionConflict"], WriteError::Conflict),
            (&["None", "ConditionalCheckFailed"], WriteError::Exists),
            (&["None", "None", "ConditionalCheckFailed"], year_changed),
            (
                &["None", "None", "None", "ConditionalCheckFailed"],
                WriteError::AccountTitleDeleted(id),
            ),
        ];
        for (reasons, refusal) in cases {
            let sent = Transactions::default();
            let books = books(&[
                &nothing_booked(),
                &transact(&sent).then_error(canceled(reasons)),
            ])
            .await;

            let refused = books.write_fixed_asset_register(&write).await;

            assert_eq!(refused, Err(refusal));
        }
    }

    #[tokio::test]
    async fn reads_the_register_version_and_then_every_asset_that_is_not_deleted() {
        let mut other = disposed_machine_item(true);
        other.insert(
            "sk".to_owned(),
            s("FA#00000000-0000-4000-8000-00000000fa02"),
        );
        let items = vec![disposed_machine_item(false), other];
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
        let mut without_life = disposed_machine_item(false);
        without_life.remove("useful_life");
        let mut life_unused = disposed_machine_item(false);
        life_unused.insert("method".to_owned(), s("lumpSum"));
        let mut cash = disposed_machine_item(false);
        cash.insert("account_title_id".to_owned(), s("expense_depreciation"));

        let mut without_kind = disposed_machine_item(false);
        without_kind.remove("kind");
        let mut backwards = disposed_machine_item(false);
        backwards.insert("in_service_on".to_owned(), s("2026-02-01"));

        for item in [without_life, life_unused, cash, without_kind, backwards] {
            assert!(asset(&item).is_err(), "{item:?}");
        }
        assert_eq!(asset(&disposed_machine_item(false)), Ok(disposed()));
    }
}
