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

    pub fn business_part_of(self, amount: i64) -> i64 {
        let hundredths = i128::from(amount) * i128::from(self.0);
        let rounded_up = (hundredths + 99 * hundredths.signum()) / 100;
        i64::try_from(rounded_up).expect("a share of an amount is at most the amount")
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

    #[test]
    fn rounds_the_business_part_up_to_the_yen() {
        let cases = [
            (101, 50, 51),
            (100, 50, 50),
            (1, 1, 1),
            (99, 0, 0),
            (i64::MAX, 100, i64::MAX),
        ];
        for (amount, percent, part) in cases {
            let share = BusinessShare::new(percent).unwrap();
            assert_eq!(
                share.business_part_of(amount),
                part,
                "{percent}% of {amount}"
            );
        }
    }

    #[test]
    fn takes_the_same_part_of_a_refund_as_of_a_payment() {
        for (amount, percent) in [(101, 50), (100, 50), (1, 1), (99, 0), (i64::MAX, 100)] {
            let share = BusinessShare::new(percent).unwrap();
            assert_eq!(
                share.business_part_of(-amount),
                -share.business_part_of(amount),
                "{percent}% of {amount}"
            );
        }
    }
}
