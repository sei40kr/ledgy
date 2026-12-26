mod sched; mod stepped;
use std::collections::*;
use application::{fakes::*, ports::*, principal::Principal, *};
use chrono::{DateTime, NaiveDate, Utc};
use domain::{account_title::*, fiscal_year::*, ids::*, money::*, monthly_summary::*, name::Name, partner::Partner, transaction::*};
use sched::*; use stepped::*;

const T: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
fn tid() -> TenantId { TenantId::new(T).unwrap() }
fn me() -> Principal { Principal::new(UserId::new("alice").unwrap(), [tid()].into_iter().collect()) }
fn at(s: i64) -> DateTime<Utc> { DateTime::from_timestamp(s, 0).unwrap() }
fn tx(n: u8) -> TransactionId { TransactionId::new(format!("00000000-0000-4000-8000-0000000000{n:02x}")).unwrap() }
fn std_id(name: &str) -> AccountTitleId { domain::standard_account_titles::standard_account_titles().into_iter().find(|a| a.name() == name).unwrap().id() }
fn own_id() -> AccountTitleId { "expense_own".parse().unwrap() }
fn pid(s: &str) -> PartnerId { PartnerId::new(s).unwrap() }
fn d(y: i32, m: u32) -> NaiveDate { NaiveDate::from_ymd_opt(y, m, 1).unwrap() }
fn rev(n: u64) -> RevisionNumber { RevisionNumber::new(n.try_into().unwrap()) }
fn input(date: NaiveDate, expense: AccountTitleId, yen: i64, partners: &[&str]) -> record_transaction::ContentInput {
    let side = |id| record_transaction::SideInput { account_title_id: id, amount: PositiveMonetaryAmount::new(MonetaryAmount::new(yen).unwrap()).unwrap(), tax_category: None };
    record_transaction::ContentInput { date, lines: vec![domain::transaction::Line { sides: LineSides::Both { debit: side(expense), credit: side(std_id("現金")) }, memo: String::new() }],
        partners: partners.iter().map(|p| pid(p)).collect(), tags: BTreeSet::new(), supporting_documents: BTreeSet::new() }
}
fn supplies() -> AccountTitleId { std_id("消耗品費") }
fn y(n: i32) -> FiscalYearId { FiscalYearId::new(n) }
macro_rules! task { ($name:literal, $l:expr, |$x:ident, $p:ident, $t:ident| $body:expr) => {{ let $x = $l.clone(); ($name, Box::pin(async move { let ($p, $t) = (me(), tid()); let _ = (&$p, &$t); $body }) as Task) }}; }
fn dbg<T: std::fmt::Debug, E: std::fmt::Debug>(r: Result<T, E>) -> String { match r { Ok(_) => "Ok".into(), Err(e) => format!("Err({e:?})") } }

/// Two open years, partner p-1 named "a", and optionally transaction 1 in 2025-01 naming it.
fn setup(opts: Opts, recorded: bool) -> SteppedLedger {
    let inner = InMemoryLedger::default();
    let quiet = SteppedLedger { inner: inner.clone(), opts: Opts::default() };
    for n in [2025, 2026] { inner.put_fiscal_year(&tid(), OpenFiscalYear::new(y(n), ConsumptionTaxMethod::Exempt).into()); }
    block(async {
        create_partner::create_partner(&quiet, &me(), &tid(), pid("p-1"), Name::new("a").unwrap()).await.unwrap();
        if recorded { record_transaction::record_transaction(&quiet, &me(), &tid(), tx(1), input(d(2025, 1), supplies(), 100, &["p-1"]), at(0)).await.unwrap(); }
    });
    SteppedLedger { inner, opts }
}
fn books(l: &SteppedLedger) -> InMemoryBooks { block(l.inner.open(&me().require_member(&tid()).unwrap())).unwrap() }

/// The invariants of the books, checked after every single storage operation.
fn invariants(l: &SteppedLedger, ids: Vec<TransactionId>) -> Box<dyn FnMut() -> Result<(), String>> {
    let b = books(l);
    let read = move || {
        let years: BTreeMap<_, _> = block(b.fiscal_years()).unwrap().into_iter().map(|y| (y.id(), y)).collect();
        let txs: Vec<_> = ids.iter().filter_map(|i| Some((block(b.transaction(i)).unwrap()?, block(b.revisions(i)).unwrap()))).collect();
        let summaries = block(b.monthly_summaries()).unwrap();
        let mut partners = Vec::new();
        for p in ["p-1", "p-2", "p-3"] { if let Some(s) = block(b.partner(&pid(p))).unwrap() { partners.push(s); } }
        (years, txs, summaries, partners)
    };
    let mut before = read();
    Box::new(move || {
        let now = read();
        let (years, txs, summaries, partners) = &now;
        // 4: summaries are the sum of the live transactions
        let mut sums: BTreeMap<Month, AccountTitleTotals> = BTreeMap::new();
        let mut used = BTreeSet::new();
        for (t, revs) in txs {
            if revs.last() != Some(t.current()) { return Err("copy differs from current revision".into()); }
            if let Transaction::Live(live) = t {
                used.extend(live.current.content.partners().iter().cloned());
                for (m, ts) in summary_deltas(None, Some(&live.current.content)) { for (id, s) in ts { let e = sums.entry(m).or_default().entry(id).or_default(); e.debit += s.debit; e.credit += s.credit; } }
            }
        }
        let stored: BTreeMap<_, _> = summaries.iter().filter(|s| !s.totals.is_empty()).map(|s| (s.month, s.totals.clone())).collect();
        if stored != sums { return Err("summaries differ from live transactions".into()); }
        // 15: in use exactly while referenced, a referenced item is live, names unique
        for p in partners { if p.in_use != used.contains(&p.value.id) { return Err(format!("refs of {:?} wrong", p.value.id)); } }
        for u in &used { if !partners.iter().any(|p| p.value.id == *u) { return Err(format!("live transaction names deleted partner {u:?}")); } }
        let names: BTreeSet<_> = partners.iter().map(|p| p.value.name.as_str()).collect();
        if names.len() != partners.len() { return Err("duplicate partner name".into()); }
        // 3 and 12: history only grows, and no transaction of a year closed before this operation changed
        for (t, revs) in txs {
            let old = before.1.iter().find(|(o, _)| o.id() == t.id());
            let old_revs = old.map(|o| o.1.as_slice()).unwrap_or(&[]);
            if !revs.starts_with(old_revs) { return Err("history rewritten".into()); }
            if revs.len() != old_revs.len() {
                let dates = old.map(|(o, _)| o.current().content.date()).into_iter().chain([t.current().content.date()]);
                for date in dates { let id = FiscalYearId::of(date); if matches!(before.0.get(&id), Some(FiscalYear::Closed(_))) { return Err(format!("wrote into closed {id:?}")); } }
            }
        }
        let _ = years;
        before = now;
        Ok(())
    })
}
fn ok() -> Box<dyn FnMut(&[String]) -> Result<(), String>> { Box::new(|_| Ok(())) }
fn no_storage_error() -> Box<dyn FnMut(&[String]) -> Result<(), String>> { Box::new(|o| match o.iter().find(|s| s.contains("Storage(")) { Some(s) => Err(format!("internal error: {s}")), None => Ok(()) }) }

fn writes_vs_close(opts: Opts) -> Run {
    let l = setup(opts, true);
    let tasks = vec![
        task!("move", l, |x, p, t| dbg(change_transaction::update_transaction(&x, &p, &t, tx(1), rev(1), input(d(2026, 2), supplies(), 100, &[]), at(1)).await)),
        task!("close25", l, |x, p, t| dbg(change_fiscal_year::close_fiscal_year(&x, &p, &t, y(2025), at(2)).await)),
        task!("record", l, |x, p, t| dbg(record_transaction::record_transaction(&x, &p, &t, tx(2), input(d(2025, 1), supplies(), 7, &["p-1"]), at(3)).await)),
    ];
    Run { tasks, observe: invariants(&l, vec![tx(1), tx(2)]), end: no_storage_error() }
}
fn refs_vs_delete(opts: Opts) -> Run {
    let l = setup(opts, false);
    let tasks = vec![
        task!("record", l, |x, p, t| dbg(record_transaction::record_transaction(&x, &p, &t, tx(1), input(d(2025, 1), supplies(), 7, &["p-1"]), at(3)).await)),
        task!("delete", l, |x, p, t| dbg(change_partner::delete_partner(&x, &p, &t, pid("p-1")).await)),
        task!("add", l, |x, p, t| dbg(create_partner::create_partner(&x, &p, &t, pid("p-2"), Name::new("a").unwrap()).await)),
        task!("rename", l, |x, p, t| dbg(change_partner::rename_partner(&x, &p, &t, pid("p-1"), Name::new("b").unwrap()).await)),
    ];
    Run { tasks, observe: invariants(&l, vec![tx(1)]), end: no_storage_error() }
}
fn same_base(opts: Opts) -> Run {
    let l = setup(opts, true);
    let tasks = vec![
        task!("update", l, |x, p, t| dbg(change_transaction::update_transaction(&x, &p, &t, tx(1), rev(1), input(d(2026, 2), supplies(), 5, &[]), at(1)).await)),
        task!("delete", l, |x, p, t| dbg(change_transaction::delete_transaction(&x, &p, &t, tx(1), rev(1), at(2)).await)),
    ];
    Run { tasks, observe: invariants(&l, vec![tx(1)]), end: Box::new(|o| if o.iter().filter(|s| *s == "Ok").count() == 1 { Ok(()) } else { Err("not exactly one winner".into()) }) }
}
/// Invariant 5: once transaction 1 is stored, resending it returns it.
fn retry_after(what: &'static str) -> Run {
    let l = setup(Opts::default(), false);
    let send = |l: &SteppedLedger| { let x = l.clone(); async move { record_transaction::record_transaction(&x, &me(), &tid(), tx(1), input(d(2025, 1), supplies(), 7, &["p-1"]), at(3)).await } };
    let (first, again) = (send(&l), send(&l));
    let mut tasks = vec![("client", Box::pin(async move { let a = dbg(first.await); if a != "Ok" { return format!("first {a}"); } format!("resend {}", dbg(again.await)) }) as Task)];
    if what == "close" { tasks.push(task!("close25", l, |x, p, t| dbg(change_fiscal_year::close_fiscal_year(&x, &p, &t, y(2025), at(2)).await))); }
    else { tasks.push(task!("other", l, |x, p, t| {
        let a = change_transaction::update_transaction(&x, &p, &t, tx(1), rev(1), input(d(2025, 1), supplies(), 7, &[]), at(4)).await;
        if a.is_ok() { dbg(change_partner::delete_partner(&x, &p, &t, pid("p-1")).await) } else { dbg(a) } })); }
    Run { tasks, observe: Box::new(|| Ok(())), end: Box::new(|o| if o[0].starts_with("resend Err") { Err("the stored transaction's own resend is refused".into()) } else { Ok(()) }) }
}
/// "Conflict" tells the user nothing was written.
fn close_with_lost_response() -> Run {
    let l = setup(Opts { lost_response: true, ..Opts::default() }, false);
    let i = l.inner.clone();
    Run { tasks: vec![task!("close25", l, |x, p, t| dbg(change_fiscal_year::close_fiscal_year(&x, &p, &t, y(2025), at(2)).await))], observe: Box::new(|| Ok(())),
        end: Box::new(move |o| if o[0].contains("Conflict") && matches!(i.fiscal_year(&tid(), y(2025)), Some(FiscalYear::Closed(_))) { Err("reported as not applied, but the year is closed".into()) } else { Ok(()) }) }
}
fn new_title_during_trial_balance() -> Run {
    let l = setup(Opts::default(), false);
    let tasks = vec![
        task!("trial_balance", l, |x, p, t| dbg(trial_balance::get_trial_balance(&x, &p, &t, y(2025)).await)),
        task!("writer", l, |x, p, t| {
            add_account_title::add_account_title(&x, &p, &t, own_id(), Name::new("研究費X").unwrap(), "supplies", Some(TaxCategory::Taxable10)).await.unwrap();
            dbg(record_transaction::record_transaction(&x, &p, &t, tx(2), input(d(2025, 1), own_id(), 7, &[]), at(3)).await) }),
    ];
    Run { tasks, observe: Box::new(|| Ok(())), end: no_storage_error() }
}
/// A read overlapping a move must equal the read before it or the read after it.
fn read_vs_move(ledger: bool, torn: bool, to: NaiveDate) -> Run {
    let months = if torn { vec![Month::of(d(2025, 1)), Month::of(to)] } else { vec![] };
    let l = setup(Opts { torn_summaries: months, ..Opts::default() }, true);
    async fn read(x: &SteppedLedger, ledger: bool) -> String {
        if ledger { let g = general_ledger::get_general_ledger(x, &me(), &tid(), y(2026), std_id("現金")).await.unwrap(); format!("opening {:?} entries {} closing {:?}", g.opening, g.entries.len(), g.closing) }
        else { let b = trial_balance::get_trial_balance(x, &me(), &tid(), y(2025)).await.unwrap(); format!("{:?}", b.totals) }
    }
    let quiet = SteppedLedger { inner: l.inner.clone(), opts: Opts::default() };
    let before = block(read(&quiet, ledger));
    let x = l.clone();
    let tasks = vec![("read", Box::pin(async move { read(&x, ledger).await }) as Task),
        task!("move", l, |x, p, t| dbg(change_transaction::update_transaction(&x, &p, &t, tx(1), rev(1), input(to, supplies(), 100, &["p-1"]), at(1)).await))];
    Run { tasks, observe: Box::new(|| Ok(())), end: Box::new(move |o| { let after = block(read(&quiet, ledger)); if o[0] == before || o[0] == after { Ok(()) } else { Err(format!("read a state that never existed: before={before} after={after}")) } }) }
}
fn main() {
    let _ = (ok(), HashMap::<u8, Partner>::new());
    println!("== writes, invariants after every storage operation");
    explore("move || close year || record", || writes_vs_close(Opts::default()));
    explore("record || delete || add || rename partner", || refs_vs_delete(Opts::default()));
    explore("update || delete on one base revision", || same_base(Opts::default()));
    println!("== mutations, which must FAIL");
    explore("without the fiscal year check", || writes_vs_close(Opts { drop_year_check: true, ..Opts::default() }));
    explore("without reference counts", || refs_vs_delete(Opts { drop_ref_counts: true, ..Opts::default() }));
    println!("== retries");
    explore("resend record || close year", || retry_after("close"));
    explore("resend record || drop and delete partner", || retry_after("partner"));
    explore("close year, response lost, SDK resends", close_with_lost_response);
    println!("== reads");
    explore("trial balance || add title, record on it", new_title_during_trial_balance);
    explore("trial balance (snapshot query) || move month", || read_vs_move(false, false, d(2025, 2)));
    explore("trial balance (real query) || move month", || read_vs_move(false, true, d(2025, 2)));
    explore("general ledger 2026 || move 2025 to 2026", || read_vs_move(true, false, d(2026, 2)));
}
