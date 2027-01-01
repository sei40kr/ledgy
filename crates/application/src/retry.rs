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

    const CONFLICT: Result<(), &str> = Err("conflict");

    #[tokio::test]
    async fn tries_again_until_nothing_conflicts() {
        assert_eq!(attempts(&[CONFLICT, CONFLICT, Ok(())]).await, (3, Ok(())));
    }

    #[tokio::test]
    async fn returns_any_other_refusal_at_once() {
        assert_eq!(
            attempts(&[CONFLICT, Err("closed"), Ok(())]).await,
            (2, Err("closed"))
        );
    }

    #[tokio::test]
    async fn gives_up_when_conflicts_never_end() {
        assert_eq!(attempts(&[CONFLICT]).await, (MAX_ATTEMPTS, CONFLICT));
    }
}
