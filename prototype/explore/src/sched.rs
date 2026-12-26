//! Stateless model checking: rerun a scenario under every schedule of its tasks.
use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

thread_local! { static CHOICES: RefCell<(Vec<(usize, usize)>, usize)> = const { RefCell::new((Vec::new(), 0)) }; }

/// Picks one of `n` branches; the search visits all of them.
pub fn choose(n: usize) -> usize {
    CHOICES.with_borrow_mut(|(trail, at)| {
        if *at == trail.len() { trail.push((0, n)); }
        assert_eq!(trail[*at].1, n, "nondeterministic scenario");
        *at += 1;
        trail[*at - 1].0
    })
}
/// Moves to the next unexplored trail; false when none is left.
fn advance() -> bool {
    CHOICES.with_borrow_mut(|(trail, at)| {
        *at = 0;
        while let Some((c, n)) = trail.pop() {
            if c + 1 < n { trail.push((c + 1, n)); return true; }
        }
        false
    })
}
pub struct Step(bool);
impl Future for Step {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 { Poll::Ready(()) } else { self.0 = true; Poll::Pending }
    }
}
/// A point where any other task may run.
pub fn step() -> Step { Step(false) }

pub fn block<T>(f: impl Future<Output = T>) -> T {
    let mut f = std::pin::pin!(f);
    loop { if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) { return v; } }
}
pub type Task = Pin<Box<dyn Future<Output = String>>>;
pub struct Run { pub tasks: Vec<(&'static str, Task)>, pub observe: Box<dyn FnMut()->Result<(), String>>, pub end: Box<dyn FnMut(&[String])->Result<(), String>> }

/// Explores every schedule; returns (schedules, violating, first counterexample).
pub fn explore(name: &str, scenario: impl Fn() -> Run) {
    let started = std::time::Instant::now();
    let (mut n, mut bad, mut first) = (0u64, 0u64, None);
    loop {
        let Run { tasks, mut observe, mut end } = scenario();
        let names: Vec<_> = tasks.iter().map(|t| t.0).collect();
        let mut tasks: Vec<Option<Task>> = tasks.into_iter().map(|t| Some(t.1)).collect();
        let mut out = vec![String::new(); tasks.len()];
        let mut trace = Vec::new();
        let mut verdict = Ok(());
        // Run every task up to its first port call: nothing shared is touched.
        for (i, t) in tasks.iter_mut().enumerate() {
            if let Poll::Ready(v) = t.as_mut().unwrap().as_mut().poll(&mut Context::from_waker(Waker::noop())) { out[i] = v; *t = None; }
        }
        loop {
            let ready: Vec<_> = (0..tasks.len()).filter(|i| tasks[*i].is_some()).collect();
            if ready.is_empty() { break; }
            let i = ready[if ready.len() == 1 { 0 } else { choose(ready.len()) }];
            trace.push(names[i]);
            if let Poll::Ready(v) = tasks[i].as_mut().unwrap().as_mut().poll(&mut Context::from_waker(Waker::noop())) { out[i] = v; tasks[i] = None; }
            if verdict.is_ok() { verdict = observe(); }
        }
        if verdict.is_ok() { verdict = end(&out); }
        n += 1;
        if let Err(why) = verdict { bad += 1; if first.is_none() { first = Some((why, trace, out)); } }
        if !advance() { break; }
        if n >= 3_000_000 { println!("  (capped)"); CHOICES.with_borrow_mut(|c| *c = Default::default()); break; }
    }
    println!("{} {name}: {n} schedules, {bad} violating, {:.1?}", if bad == 0 { "PASS" } else { "FAIL" }, started.elapsed());
    if let Some((why, trace, out)) = first { println!("   why:   {why}\n   trace: {}", trace.join(" > ")); for (n, o) in names_out(&out) { println!("   out[{n}] {o}"); } }
}
fn names_out(o: &[String]) -> impl Iterator<Item = (usize, String)> + '_ { o.iter().enumerate().map(|(i, s)| (i, s.chars().take(230).collect())) }
