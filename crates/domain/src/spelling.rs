//! The camelCase spellings that name enum variants on the wire and in
//! storage. A spelling is an identifier, not display text, and stored items
//! hold it, so it never changes once used.

/// Gives a fieldless enum one spelling per variant: `ALL`, `SPELLINGS`,
/// `spelling`, and `from_spelling`.
macro_rules! spellings {
    ($type:ty { $($(#[$attribute:meta])* $variant:ident => $spelling:literal),+ $(,)? }) => {
        impl $type {
            /// Every variant, in declaration order.
            pub const ALL: &'static [Self] = &[$($(#[$attribute])* Self::$variant),+];

            /// The spelling of every variant, in declaration order.
            pub const SPELLINGS: &'static [&'static str] = &[$($(#[$attribute])* $spelling),+];

            pub fn spelling(self) -> &'static str {
                match self {
                    $($(#[$attribute])* Self::$variant => $spelling),+
                }
            }

            pub fn from_spelling(spelling: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.spelling() == spelling)
            }
        }
    };
}

pub(crate) use spellings;
