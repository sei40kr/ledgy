#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BusinessShare(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusinessShareOutOfRangeError {
    pub percent: u64,
}

impl BusinessShare {
    pub fn new(percent: u64) -> Result<Self, BusinessShareOutOfRangeError> {
        u8::try_from(percent)
            .ok()
            .filter(|percent| *percent <= 100)
            .map(Self)
            .ok_or(BusinessShareOutOfRangeError { percent })
    }

    pub fn percent(self) -> u8 {
        self.0
    }

    /// The business part of `amount` yen, which is not negative. A fraction of
    /// a yen counts as business.
    pub fn business_part(self, amount: i64) -> i64 {
        let hundredths = i128::from(amount) * i128::from(self.0);
        i64::try_from((hundredths + 99) / 100).expect("a part is at most the whole")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_a_business_share_of_0_to_100_percent() {
        for percent in [0, 100] {
            assert_eq!(
                BusinessShare::new(percent).map(|share| share.percent().into()),
                Ok(percent)
            );
        }
        for percent in [101, 256] {
            assert_eq!(
                BusinessShare::new(percent),
                Err(BusinessShareOutOfRangeError { percent })
            );
        }
    }
}
