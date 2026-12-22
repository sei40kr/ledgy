/// The most characters a name may have.
pub const MAX_NAME_LENGTH: usize = 100;

/// The name of an account title, a partner, or a tag: not blank, and at most
/// [`MAX_NAME_LENGTH`] characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// The name is empty or only whitespace.
    Blank,
    TooLong {
        length: usize,
    },
}

impl Name {
    pub fn new(value: impl Into<String>) -> Result<Self, NameError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(NameError::Blank);
        }
        let length = value.chars().count();
        if length > MAX_NAME_LENGTH {
            return Err(NameError::TooLong { length });
        }
        Ok(Self(value))
    }

    /// A name spelled in the code, such as a standard account title's. It
    /// skips the checks of [`Name::new`], so pass only a literal that passes them.
    pub(crate) fn from_static(value: &'static str) -> Self {
        Self(value.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_blank_name() {
        for value in ["", " ", "\u{3000}\t"] {
            assert_eq!(Name::new(value), Err(NameError::Blank), "{value:?}");
        }
    }

    #[test]
    fn counts_characters_not_bytes_up_to_the_limit() {
        let longest = "取".repeat(MAX_NAME_LENGTH);
        assert_eq!(Name::new(longest.clone()).unwrap().as_str(), longest);
        assert_eq!(
            Name::new("取".repeat(MAX_NAME_LENGTH + 1)),
            Err(NameError::TooLong { length: 101 })
        );
    }
}
