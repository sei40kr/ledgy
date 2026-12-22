//! Money, in integer yen only.
//!
//! An amount enters the domain as a [`MonetaryAmount`]; totals summed from
//! validated amounts are plain `i64` yen, and an account title's balance is a
//! [`Balance`].

/// The largest number of yen a monetary amount may hold: 2^53 - 1, the largest
/// integer every JSON client reads exactly.
pub const MAX_SAFE_YEN: i64 = (1 << 53) - 1;

/// An amount of yen: a safe integer, between -(2^53 - 1) and 2^53 - 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MonetaryAmount(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonetaryAmountOutOfRangeError {
    pub value: i64,
}

impl MonetaryAmount {
    pub fn new(value: i64) -> Result<Self, MonetaryAmountOutOfRangeError> {
        if !(-MAX_SAFE_YEN..=MAX_SAFE_YEN).contains(&value) {
            return Err(MonetaryAmountOutOfRangeError { value });
        }
        Ok(Self(value))
    }

    pub fn value(self) -> i64 {
        self.0
    }
}

/// A monetary amount above zero: the only kind a side of a line carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PositiveMonetaryAmount(MonetaryAmount);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonetaryAmountNotPositiveError {
    pub amount: MonetaryAmount,
}

impl PositiveMonetaryAmount {
    pub fn new(amount: MonetaryAmount) -> Result<Self, MonetaryAmountNotPositiveError> {
        if amount.value() <= 0 {
            return Err(MonetaryAmountNotPositiveError { amount });
        }
        Ok(Self(amount))
    }

    pub fn value(self) -> i64 {
        self.0.value()
    }
}

/// An account title's balance: its debits minus its credits, in yen. A
/// liability or 元入金 normally has a negative balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Balance(i64);

impl Balance {
    pub const ZERO: Self = Self(0);

    pub fn new(value: i64) -> Self {
        Self(value)
    }

    pub fn value(self) -> i64 {
        self.0
    }

    /// The balance after `debit` yen are debited and `credit` yen credited.
    pub fn after(self, debit: i64, credit: i64) -> Self {
        Self(self.0 + debit - credit)
    }
}

impl std::ops::AddAssign for Balance {
    fn add_assign(&mut self, other: Self) {
        self.0 += other.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_every_safe_integer() {
        assert_eq!(
            MonetaryAmount::new(MAX_SAFE_YEN).unwrap().value(),
            9_007_199_254_740_991
        );
        assert_eq!(
            MonetaryAmount::new(-MAX_SAFE_YEN).unwrap().value(),
            -9_007_199_254_740_991
        );
        assert_eq!(MonetaryAmount::new(0).unwrap().value(), 0);
    }

    #[test]
    fn rejects_an_integer_beyond_the_safe_range() {
        for value in [MAX_SAFE_YEN + 1, -MAX_SAFE_YEN - 1, i64::MAX, i64::MIN] {
            assert_eq!(
                MonetaryAmount::new(value),
                Err(MonetaryAmountOutOfRangeError { value })
            );
        }
    }

    #[test]
    fn accepts_only_a_positive_amount_as_positive() {
        let amount = |value| MonetaryAmount::new(value).unwrap();
        assert_eq!(PositiveMonetaryAmount::new(amount(1)).unwrap().value(), 1);
        for value in [0, -1] {
            assert_eq!(
                PositiveMonetaryAmount::new(amount(value)),
                Err(MonetaryAmountNotPositiveError {
                    amount: amount(value)
                })
            );
        }
    }
}
