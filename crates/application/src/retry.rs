const MAX_ATTEMPTS: usize = 20;

pub(crate) async fn retry_conflicts<T, E, F: Future<Output = Result<T, E>>>(
    is_conflict: impl Fn(&E) -> bool,
    mut attempt: impl FnMut() -> F,
) -> Result<T, E> {
    for _ in 1..MAX_ATTEMPTS {
        match attempt().await {
            Err(error) if is_conflict(&error) => {}
            result => return result,
        }
    }
    attempt().await
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[tokio::test]
    async fn gives_up_when_conflicts_never_end() {
        let attempts = Cell::new(0);

        let result: Result<(), _> = retry_conflicts(
            |_| true,
            || async {
                attempts.set(attempts.get() + 1);
                Err("conflict")
            },
        )
        .await;

        assert_eq!(result, Err("conflict"));
        assert_eq!(attempts.get(), MAX_ATTEMPTS);
    }

    #[tokio::test]
    async fn does_not_retry_a_refusal_other_than_a_conflict() {
        let attempts = Cell::new(0);

        let result: Result<(), _> = retry_conflicts(
            |_| false,
            || async {
                attempts.set(attempts.get() + 1);
                Err("closed")
            },
        )
        .await;

        assert_eq!(result, Err("closed"));
        assert_eq!(attempts.get(), 1);
    }
}
