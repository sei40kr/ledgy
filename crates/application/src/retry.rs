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

    async fn attempts(results: &[Result<(), &'static str>]) -> (usize, Result<(), &'static str>) {
        let made = Cell::new(0);
        let result = retry_conflicts(
            |error| *error == "conflict",
            || async {
                let result = results[made.get().min(results.len() - 1)];
                made.set(made.get() + 1);
                result
            },
        )
        .await;
        (made.get(), result)
    }

    #[tokio::test]
    async fn retries_conflicts_alone_and_gives_up_in_the_end() {
        let conflict = Err("conflict");

        assert_eq!(attempts(&[conflict, conflict, Ok(())]).await, (3, Ok(())));
        assert_eq!(
            attempts(&[conflict, Err("closed")]).await,
            (2, Err("closed"))
        );
        assert_eq!(attempts(&[conflict]).await, (MAX_ATTEMPTS, conflict));
    }
}
