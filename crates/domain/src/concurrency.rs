#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConcurrencyVersion(u64);

impl ConcurrencyVersion {
    pub const UNVERSIONED: Self = Self(0);

    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn get(self) -> u64 {
        self.0
    }

    pub fn next(self) -> Self {
        Self(
            self.0
                .checked_add(1)
                .expect("nothing is ever written 2^64 times"),
        )
    }
}

pub trait Versioned: Sized {
    fn version(&self) -> ConcurrencyVersion;

    fn at_version(self, version: ConcurrencyVersion) -> Self;
}
