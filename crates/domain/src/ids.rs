use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;

use chrono::{Datelike, NaiveDate};

/// A tenant, named the same as the Cognito group that lists its members. It
/// is a UUID of any version in canonical form, lowercase and hyphenated, so one
/// tenant has exactly one spelling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TenantId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TenantIdFormatError;

impl TenantId {
    pub fn new(value: impl Into<String>) -> Result<Self, TenantIdFormatError> {
        let value = value.into();
        if !is_canonical_uuid(&value) {
            return Err(TenantIdFormatError);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A user, the `sub` of their Cognito access token.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserId(String);

/// The part of an account title ID after its category's prefix.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccountTitleIdSuffix(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PartnerId(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TagId(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SupportingDocumentId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmptyIdError;

macro_rules! string_id {
    ($name:ident) => {
        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, EmptyIdError> {
                let value = value.into();
                if value.is_empty() {
                    return Err(EmptyIdError);
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id!(UserId);
string_id!(AccountTitleIdSuffix);
string_id!(PartnerId);
string_id!(TagId);
string_id!(SupportingDocumentId);

impl AccountTitleIdSuffix {
    /// A suffix spelled in the code, such as a standard account title's. It
    /// skips the emptiness check, so pass only a non-empty literal.
    pub(crate) fn from_static(value: &'static str) -> Self {
        Self(value.to_owned())
    }
}

macro_rules! account_title_id {
    ($name:ident, $prefix:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(AccountTitleIdSuffix);

        impl $name {
            const PREFIX: &str = $prefix;

            pub fn new(suffix: AccountTitleIdSuffix) -> Self {
                Self(suffix)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}_{}", Self::PREFIX, self.0.as_str())
            }
        }
    };
}

account_title_id!(AssetAccountTitleId, "asset");
account_title_id!(LiabilityAccountTitleId, "liability");
account_title_id!(EquityAccountTitleId, "equity");
account_title_id!(RevenueAccountTitleId, "revenue");
account_title_id!(ExpenseAccountTitleId, "expense");

/// An account title whose category is known only at run time. Its one
/// spelling is `<category>_<suffix>`, such as `asset_…` or `expense_…`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AccountTitleId {
    Asset(AssetAccountTitleId),
    Liability(LiabilityAccountTitleId),
    Equity(EquityAccountTitleId),
    Revenue(RevenueAccountTitleId),
    Expense(ExpenseAccountTitleId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountTitleIdFormatError {
    UnknownPrefix,
    EmptySuffix,
}

impl FromStr for AccountTitleId {
    type Err = AccountTitleIdFormatError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (prefix, suffix) = value
            .split_once('_')
            .ok_or(AccountTitleIdFormatError::UnknownPrefix)?;
        let suffix = || {
            AccountTitleIdSuffix::new(suffix).map_err(|_| AccountTitleIdFormatError::EmptySuffix)
        };
        Ok(match prefix {
            AssetAccountTitleId::PREFIX => Self::Asset(AssetAccountTitleId(suffix()?)),
            LiabilityAccountTitleId::PREFIX => Self::Liability(LiabilityAccountTitleId(suffix()?)),
            EquityAccountTitleId::PREFIX => Self::Equity(EquityAccountTitleId(suffix()?)),
            RevenueAccountTitleId::PREFIX => Self::Revenue(RevenueAccountTitleId(suffix()?)),
            ExpenseAccountTitleId::PREFIX => Self::Expense(ExpenseAccountTitleId(suffix()?)),
            _ => return Err(AccountTitleIdFormatError::UnknownPrefix),
        })
    }
}

impl fmt::Display for AccountTitleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asset(id) => id.fmt(f),
            Self::Liability(id) => id.fmt(f),
            Self::Equity(id) => id.fmt(f),
            Self::Revenue(id) => id.fmt(f),
            Self::Expense(id) => id.fmt(f),
        }
    }
}

/// A transaction. The client chooses it, so that retrying a creation finds the
/// first attempt. It is a UUID of any version in canonical form, lowercase and
/// hyphenated, so one UUID has exactly one spelling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TransactionId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransactionIdFormatError;

impl TransactionId {
    pub fn new(value: impl Into<String>) -> Result<Self, TransactionIdFormatError> {
        let value = value.into();
        if !is_canonical_uuid(&value) {
            return Err(TransactionIdFormatError);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `value` is a UUID spelled lowercase and hyphenated, with no braces
/// or `urn:uuid:` prefix.
fn is_canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// A fiscal year, identified by its calendar year: a sole proprietor's fiscal
/// year always runs from January to December.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FiscalYearId(i32);

impl FiscalYearId {
    pub fn new(year: i32) -> Self {
        Self(year)
    }

    pub fn of(date: NaiveDate) -> Self {
        Self(date.year())
    }

    pub fn year(self) -> i32 {
        self.0
    }
}

/// A fiscal year the books may gain. A stored year may lie outside the range,
/// so [`FiscalYearId`] itself takes any year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatableFiscalYearId(FiscalYearId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FiscalYearOutOfRangeError {
    pub year: i32,
}

impl CreatableFiscalYearId {
    /// 青色申告 began with the 1950 tax reform.
    pub const MIN: i32 = 1950;
    pub const MAX: i32 = 2100;

    pub fn new(year: i32) -> Result<Self, FiscalYearOutOfRangeError> {
        if !(Self::MIN..=Self::MAX).contains(&year) {
            return Err(FiscalYearOutOfRangeError { year });
        }
        Ok(Self(FiscalYearId::new(year)))
    }

    pub fn id(self) -> FiscalYearId {
        self.0
    }
}

/// A revision's place in its transaction's history, counting from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RevisionNumber(NonZeroU64);

impl RevisionNumber {
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    pub fn new(value: NonZeroU64) -> Self {
        Self(value)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }

    pub fn next(self) -> Self {
        Self(
            self.0
                .checked_add(1)
                .expect("a transaction never reaches 2^64 revisions"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_an_empty_id() {
        assert_eq!(UserId::new(""), Err(EmptyIdError));
        assert_eq!(UserId::new("u-1").unwrap().as_str(), "u-1");
    }

    #[test]
    fn accepts_a_canonical_lowercase_uuid_as_a_tenant_id() {
        let id = TenantId::new("8a6f2c1e-3b4d-4e5f-9a0b-1c2d3e4f5a6b").unwrap();
        assert_eq!(id.as_str(), "8a6f2c1e-3b4d-4e5f-9a0b-1c2d3e4f5a6b");
    }

    #[test]
    fn rejects_a_tenant_id_that_is_not_a_canonical_uuid() {
        for value in [
            "",
            "t-1",
            "admins",
            "8A6F2C1E-3B4D-4E5F-9A0B-1C2D3E4F5A6B",
            "8a6f2c1e3b4d4e5f9a0b1c2d3e4f5a6b",
            "{8a6f2c1e-3b4d-4e5f-9a0b-1c2d3e4f5a6b}",
            "urn:uuid:8a6f2c1e-3b4d-4e5f-9a0b-1c2d3e4f5a6b",
        ] {
            assert_eq!(TenantId::new(value), Err(TenantIdFormatError), "{value}");
        }
    }

    fn suffix(value: &str) -> AccountTitleIdSuffix {
        AccountTitleIdSuffix::new(value).unwrap()
    }

    #[test]
    fn reads_the_category_of_an_account_title_id_from_its_prefix() {
        for (value, id) in [
            (
                "asset_cash",
                AccountTitleId::Asset(AssetAccountTitleId::new(suffix("cash"))),
            ),
            (
                "liability_loan",
                AccountTitleId::Liability(LiabilityAccountTitleId::new(suffix("loan"))),
            ),
            (
                "equity_capital",
                AccountTitleId::Equity(EquityAccountTitleId::new(suffix("capital"))),
            ),
            (
                "revenue_sales",
                AccountTitleId::Revenue(RevenueAccountTitleId::new(suffix("sales"))),
            ),
            (
                "expense_rent_2",
                AccountTitleId::Expense(ExpenseAccountTitleId::new(suffix("rent_2"))),
            ),
        ] {
            assert_eq!(value.parse(), Ok(id.clone()), "{value}");
            assert_eq!(id.to_string(), value);
        }
    }

    #[test]
    fn refuses_an_account_title_id_without_a_known_prefix() {
        for value in [
            "",
            "cash",
            "_cash",
            "assets_cash",
            "Asset_cash",
            "asset-cash",
        ] {
            assert_eq!(
                value.parse::<AccountTitleId>(),
                Err(AccountTitleIdFormatError::UnknownPrefix),
                "{value}"
            );
        }
    }

    #[test]
    fn refuses_an_account_title_id_with_nothing_after_its_prefix() {
        for value in ["asset_", "liability_", "equity_", "revenue_", "expense_"] {
            assert_eq!(
                value.parse::<AccountTitleId>(),
                Err(AccountTitleIdFormatError::EmptySuffix),
                "{value}"
            );
        }
    }

    #[test]
    fn accepts_a_canonical_lowercase_uuid_as_a_transaction_id() {
        let id = TransactionId::new("0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d").unwrap();
        assert_eq!(id.as_str(), "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d");
    }

    #[test]
    fn rejects_a_transaction_id_that_is_not_a_canonical_uuid() {
        for value in [
            "",
            "0192F5C4-8A3E-7B21-9C4D-5E6F7A8B9C0D",
            "0192f5c48a3e7b219c4d5e6f7a8b9c0d",
            "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0",
            "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d0",
            "0192f5c4-8a3e-7b21-9c4d_5e6f7a8b9c0d",
            "g192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d",
            "{192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0}",
        ] {
            assert_eq!(
                TransactionId::new(value),
                Err(TransactionIdFormatError),
                "{value}"
            );
        }
    }

    #[test]
    fn identifies_a_fiscal_year_by_the_calendar_year_of_its_dates() {
        let new_years_eve = NaiveDate::from_ymd_opt(2025, 12, 31).unwrap();
        let new_years_day = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        assert_eq!(FiscalYearId::of(new_years_eve), FiscalYearId::new(2025));
        assert_eq!(FiscalYearId::of(new_years_day).year(), 2026);
    }

    #[test]
    fn lets_only_the_years_1950_to_2100_be_created() {
        for year in [1950, 2100] {
            assert_eq!(
                CreatableFiscalYearId::new(year).map(CreatableFiscalYearId::id),
                Ok(FiscalYearId::new(year))
            );
        }
        for year in [i32::MIN, 1949, 2101, i32::MAX] {
            assert_eq!(
                CreatableFiscalYearId::new(year),
                Err(FiscalYearOutOfRangeError { year })
            );
        }
    }

    #[test]
    fn numbers_revisions_from_one() {
        assert_eq!(RevisionNumber::FIRST.get(), 1);
        assert_eq!(RevisionNumber::FIRST.next().get(), 2);
    }
}
