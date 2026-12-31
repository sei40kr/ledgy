//! Runs a scenario under every schedule of its tasks. A task yields before
//! each storage operation, and a schedule is the order in which the tasks
//! resume, so the schedules are all the ways concurrent requests can
//! interleave their storage operations.

use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

/// More schedules than any scenario needs. A search that reaches it is
/// incomplete and panics.
const MAX_SCHEDULES: usize = 100_000;

/// A check's verdict: what is wrong, if anything.
pub type Verdict = Result<(), String>;

/// A concurrent request, or several in a row from one client. It judges its
/// own outcome.
pub struct Task {
    pub name: &'static str,
    pub future: Pin<Box<dyn Future<Output = Verdict>>>,
}

/// One fresh run of a scenario.
pub struct Run {
    pub tasks: Vec<Task>,
    /// Checked after every storage operation.
    pub invariant: Box<dyn FnMut() -> Verdict>,
}

/// The first schedule found to break a scenario.
#[derive(Debug)]
pub struct Violation {
    pub reason: String,
    /// The name of the task that ran at each step.
    pub schedule: Vec<&'static str>,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}\nschedule: {}",
            self.reason,
            self.schedule.join(" > ")
        )
    }
}

/// Runs `scenario` under every schedule until one violates it, and returns
/// how many schedules held. `scenario` must build the same run each time.
pub fn explore(scenario: impl Fn() -> Run) -> Result<usize, Violation> {
    let mut choices = Vec::new();
    for explored in 0..MAX_SCHEDULES {
        run(scenario(), &mut choices)?;
        if !advance(&mut choices) {
            return Ok(explored + 1);
        }
    }
    panic!("the scenario has more than {MAX_SCHEDULES} schedules");
}

/// Which of the unfinished tasks resumed at a step.
struct Choice {
    taken: usize,
    options: usize,
}

/// Runs one schedule: the one `choices` starts, resuming the first unfinished
/// task at each step beyond them.
fn run(run: Run, choices: &mut Vec<Choice>) -> Result<(), Violation> {
    let Run {
        mut tasks,
        mut invariant,
    } = run;
    let mut schedule = Vec::new();
    // Reaching its first storage operation takes a task through nothing shared, so the order does not matter.
    let mut started = Vec::new();
    for mut task in tasks.drain(..) {
        match resume(&mut task) {
            Poll::Pending => started.push(task),
            Poll::Ready(_) => panic!("task {} never yields", task.name),
        }
    }
    let mut tasks = started;
    for step in 0.. {
        if tasks.is_empty() {
            break;
        }
        if step == choices.len() {
            choices.push(Choice {
                taken: 0,
                options: tasks.len(),
            });
        }
        assert_eq!(
            choices[step].options,
            tasks.len(),
            "the scenario differs between runs"
        );
        let taken = choices[step].taken;
        schedule.push(tasks[taken].name);
        let polled = resume(&mut tasks[taken]);
        let verdict = invariant().and_then(|()| match polled {
            Poll::Ready(verdict) => {
                tasks.remove(taken);
                verdict
            }
            Poll::Pending => Ok(()),
        });
        if let Err(reason) = verdict {
            return Err(Violation { reason, schedule });
        }
    }
    Ok(())
}

fn resume(task: &mut Task) -> Poll<Verdict> {
    task.future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
}

/// Moves `choices` to the start of the next schedule, or returns whether none
/// is left.
fn advance(choices: &mut Vec<Choice>) -> bool {
    while let Some(Choice { taken, options }) = choices.pop() {
        if taken + 1 < options {
            choices.push(Choice {
                taken: taken + 1,
                options,
            });
            return true;
        }
    }
    false
}

/// Yields once, so that any other task may run here.
pub async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|_| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            Poll::Pending
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn runs_every_interleaving_of_the_steps_once() {
        let logs = RefCell::new(Vec::new());
        let explored = explore(|| {
            let log = Rc::new(RefCell::new(String::new()));
            logs.borrow_mut().push(Rc::clone(&log));
            let task = |name: &'static str| {
                let log = Rc::clone(&log);
                Task {
                    name,
                    future: Box::pin(async move {
                        for _ in 0..2 {
                            yield_now().await;
                            log.borrow_mut().push_str(name);
                        }
                        Ok(())
                    }),
                }
            };
            Run {
                tasks: vec![task("a"), task("b")],
                invariant: Box::new(|| Ok(())),
            }
        });

        let logs: Vec<_> = logs.take().iter().map(|log| log.take()).collect();
        assert_eq!(explored.unwrap(), 6);
        assert_eq!(logs.len(), 6);
        assert_eq!(
            logs.iter().map(String::as_str).collect::<BTreeSet<_>>(),
            BTreeSet::from(["aabb", "abab", "abba", "baab", "baba", "bbaa"])
        );
    }

    #[test]
    fn reports_the_schedule_of_a_lost_update() {
        let violation = explore(|| {
            let (count, writes) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
            let increment = |name| {
                let (count, writes) = (Rc::clone(&count), Rc::clone(&writes));
                Task {
                    name,
                    future: Box::pin(async move {
                        yield_now().await;
                        let read = count.get();
                        yield_now().await;
                        count.set(read + 1);
                        writes.set(writes.get() + 1);
                        Ok(())
                    }),
                }
            };
            Run {
                tasks: vec![increment("a"), increment("b")],
                invariant: Box::new(move || {
                    if count.get() == writes.get() {
                        Ok(())
                    } else {
                        Err("an update was lost".to_owned())
                    }
                }),
            }
        })
        .unwrap_err();

        assert_eq!(violation.schedule, ["a", "b", "a", "b"]);
    }

    #[test]
    #[should_panic(expected = "the scenario has more than")]
    fn panics_rather_than_pass_an_incomplete_search() {
        let task = |name| Task {
            name,
            future: Box::pin(async {
                for _ in 0..10 {
                    yield_now().await;
                }
                Ok(())
            }),
        };
        let _ = explore(|| Run {
            tasks: vec![task("a"), task("b")],
            invariant: Box::new(|| Ok(())),
        });
    }
}
