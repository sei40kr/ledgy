//! A model check of the usecases: it runs the usecases themselves against the
//! in-memory ledger, under every interleaving of their storage operations.
//! Each operation is atomic here, so a storage query that reads items at
//! different moments is beyond it.

mod explorer;
mod stepped_ledger;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use domain::account_title::TaxCategory;
use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYear, OpenFiscalYear};
use domain::ids::{AccountTitleId, FiscalYearId, PartnerId, RevisionNumber, TransactionId};
use domain::monthly_summary::{AccountTitleTotals, Month, SideTotals, summary_deltas};
use domain::name::Name;
use domain::partner::Partner;
use domain::transaction::{Revision, Transaction};

use crate::add_account_title::add_account_title;
use crate::change_account_title::delete_account_title;
use crate::change_fiscal_year::{close_fiscal_year, reopen_fiscal_year};
use crate::change_partner::{ChangePartnerError, delete_partner, rename_partner};
use crate::change_tag::delete_tag;
use crate::change_transaction::{delete_transaction, update_transaction};
use crate::create_partner::{CreatePartnerError, create_partner};
use crate::delete_supporting_document::delete_supporting_document;
use crate::fakes::{InMemoryBooks, InMemoryLedger};
use crate::fixtures::{TENANT_A, tenant};
use crate::general_ledger::get_general_ledger;
use crate::ports::{Books, Ledger, Stored};
use crate::record_transaction::tests::{
    add_books, add_partner, add_tag, alice, at, day, id_of, input, journal, ledger, record,
    supplies, transaction_id,
};
use crate::record_transaction::{
    ContentInput, NamedTransaction, WriteTransactionError, record_transaction,
};
use crate::trial_balance::get_trial_balance;
use crate::upload_supporting_document::tests::add_document;
use explorer::{Run, Task, Verdict, Violation, explore};
use stepped_ledger::{Mutation, SteppedLedger};

/// The output of a future that never waits, as those over the in-memory
/// ledger never do.
fn now<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the future waits"),
    }
}

/// A task running `usecases` over its own handle to `ledger`.
fn task<F: Future<Output = Verdict> + 'static>(
    name: &'static str,
    ledger: &SteppedLedger,
    usecases: impl FnOnce(SteppedLedger) -> F,
) -> Task {
    Task {
        name,
        future: Box::pin(usecases(ledger.clone())),
    }
}

/// Accepts a success and the refusals `expected` matches.
fn accept<T, E: Debug>(result: Result<T, E>, expected: impl FnOnce(&E) -> bool) -> Verdict {
    match result {
        Err(refusal) if !expected(&refusal) => Err(format!("unexpected refusal: {refusal:?}")),
        _ => Ok(()),
    }
}

fn assert_holds(scenario: impl Fn() -> Run) {
    if let Err(violation) = explore(scenario) {
        panic!("{violation}");
    }
}

fn violation(scenario: impl Fn() -> Run) -> Violation {
    explore(scenario).expect_err("the scenario holds without the guard")
}

fn stepped(ledger: InMemoryLedger, mutation: Option<Mutation>) -> SteppedLedger {
    SteppedLedger { ledger, mutation }
}

fn books(ledger: &InMemoryLedger) -> InMemoryBooks {
    let access = alice().require_member(&tenant(TENANT_A)).unwrap();
    now(ledger.open(&access)).unwrap()
}

fn year(year: i32) -> FiscalYearId {
    FiscalYearId::new(year)
}

fn partner(id: &str) -> PartnerId {
    PartnerId::new(id).unwrap()
}

fn naming(partners: &[&str], content: ContentInput) -> ContentInput {
    ContentInput {
        partners: partners.iter().map(|id| partner(id)).collect(),
        ..content
    }
}

/// The transactions and partners the scenarios use, and the books' record of
/// them at one moment.
#[derive(PartialEq)]
struct Snapshot {
    fiscal_years: BTreeMap<FiscalYearId, FiscalYear>,
    transactions: BTreeMap<TransactionId, (Transaction, Vec<Revision>)>,
    summaries: BTreeMap<Month, AccountTitleTotals>,
    /// The partners that are not deleted.
    partners: Vec<Stored<Partner>>,
}

impl Snapshot {
    fn take(books: &InMemoryBooks) -> Self {
        let years = now(books.fiscal_years()).unwrap();
        let transactions = [1, 2].map(transaction_id).into_iter().filter_map(|id| {
            let transaction = now(books.transaction(&id)).unwrap()?;
            let revisions = now(books.revisions(&id)).unwrap();
            Some((id, (transaction, revisions)))
        });
        let summaries = now(books.monthly_summaries()).unwrap().into_iter();
        Self {
            fiscal_years: years.into_iter().map(|year| (year.id(), year)).collect(),
            transactions: transactions.collect(),
            summaries: summaries
                .filter(|summary| !summary.totals.is_empty())
                .map(|summary| (summary.month, summary.totals))
                .collect(),
            partners: ["p-1", "p-2"]
                .into_iter()
                .filter_map(|id| now(books.partner(&partner(id))).unwrap())
                .collect(),
        }
    }

    /// What must hold of the books at every moment.
    fn check(&self) -> Verdict {
        let mut summaries: BTreeMap<Month, AccountTitleTotals> = BTreeMap::new();
        let mut referenced = BTreeSet::new();
        for (transaction, revisions) in self.transactions.values() {
            if revisions.last() != Some(transaction.current()) {
                return Err("a transaction does not carry its last revision".to_owned());
            }
            let Transaction::Live(live) = transaction else {
                continue;
            };
            let content = &live.current.content;
            referenced.extend(content.partners().iter().cloned());
            for (month, deltas) in summary_deltas(None, Some(content)) {
                let summary = summaries.entry(month).or_default();
                for (id, SideTotals { debit, credit }) in deltas {
                    let totals = summary.entry(id).or_default();
                    totals.debit += debit;
                    totals.credit += credit;
                }
            }
        }
        if self.summaries != summaries {
            return Err("the summaries do not total the live transactions".to_owned());
        }
        let in_use = self.partners.iter().filter(|partner| partner.in_use);
        let in_use: BTreeSet<_> = in_use.map(|partner| partner.value.id.clone()).collect();
        if in_use != referenced {
            return Err("the partners in use are not those live transactions name".to_owned());
        }
        let names: BTreeSet<_> = self
            .partners
            .iter()
            .map(|p| p.value.name.as_str())
            .collect();
        if names.len() != self.partners.len() {
            return Err("two partners have one name".to_owned());
        }
        Ok(())
    }

    /// What must hold of one storage operation that led from `before` here.
    fn check_since(&self, before: &Self) -> Verdict {
        for (id, (transaction, revisions)) in &before.transactions {
            let Some((_, now)) = self.transactions.get(id) else {
                return Err("a transaction is gone".to_owned());
            };
            if !now.starts_with(revisions) {
                return Err("a revision was rewritten".to_owned());
            }
            if now.len() > revisions.len() && before.closed(transaction) {
                return Err("a transaction left a closed fiscal year".to_owned());
            }
        }
        for (id, (transaction, revisions)) in &self.transactions {
            let recorded = before.transactions.get(id).map_or(0, |(_, r)| r.len());
            if revisions.len() > recorded && before.closed(transaction) {
                return Err("a transaction was written into a closed fiscal year".to_owned());
            }
        }
        Ok(())
    }

    /// Whether the fiscal year `transaction` falls in is closed.
    fn closed(&self, transaction: &Transaction) -> bool {
        let id = FiscalYearId::of(transaction.current().content.date());
        matches!(self.fiscal_years.get(&id), Some(FiscalYear::Closed(_)))
    }
}

/// The invariants of the books, over the operations since the last check.
fn sound_books(ledger: &InMemoryLedger) -> Box<dyn FnMut() -> Verdict> {
    let books = books(ledger);
    let mut before = Snapshot::take(&books);
    Box::new(move || {
        let now = Snapshot::take(&books);
        if now == before {
            return Ok(());
        }
        now.check()?;
        now.check_since(&before)?;
        before = now;
        Ok(())
    })
}

/// Runs `tasks` over fiscal years 2026 and 2027, both open, and transaction 1,
/// which names partner p-1 in 2026.
fn over_two_years(
    mutation: Option<Mutation>,
    tasks: impl FnOnce(&SteppedLedger) -> Vec<Task>,
) -> Run {
    let ledger = ledger();
    let next = OpenFiscalYear::new(year(2027), ConsumptionTaxMethod::Exempt);
    ledger.put_fiscal_year(&tenant(TENANT_A), next.into());
    now(add_partner(&ledger, "p-1"));
    now(record(
        &ledger,
        naming(&["p-1"], supplies(day(2026, 1, 15), 100)),
    ))
    .unwrap();
    let ledger = stepped(ledger, mutation);
    Run {
        invariant: sound_books(&ledger.ledger),
        tasks: tasks(&ledger),
    }
}

/// Moves transaction 1 from 2026 to 2027.
fn moving(ledger: &SteppedLedger) -> Task {
    task("move", ledger, |ledger| async move {
        let (alice, tenant) = (alice(), tenant(TENANT_A));
        let (id, base) = (transaction_id(1), RevisionNumber::FIRST);
        let moved = supplies(day(2027, 2, 1), 100);
        accept(
            update_transaction(&ledger, &alice, &tenant, id, base, moved, at(2)).await,
            closed_or_conflict,
        )
    })
}

/// Deletes transaction 1.
fn deleting(ledger: &SteppedLedger) -> Task {
    task("delete", ledger, |ledger| async move {
        let (alice, tenant) = (alice(), tenant(TENANT_A));
        let (id, base) = (transaction_id(1), RevisionNumber::FIRST);
        accept(
            delete_transaction(&ledger, &alice, &tenant, id, base, at(2)).await,
            closed_or_conflict,
        )
    })
}

/// Records transaction 2 in 2026.
fn recording(ledger: &SteppedLedger) -> Task {
    task("record", ledger, |ledger| async move {
        let content = naming(&["p-1"], supplies(day(2026, 1, 20), 7));
        accept(
            send(&ledger, transaction_id(2), content).await,
            closed_or_conflict,
        )
    })
}

fn closed_or_conflict(refusal: &WriteTransactionError) -> bool {
    use WriteTransactionError as E;
    matches!(refusal, E::FiscalYearClosed(_) | E::Conflict(_))
}

/// Closes 2026.
fn closing(ledger: &SteppedLedger) -> Task {
    task(
        "close",
        ledger,
        |ledger| async move { close(&ledger).await },
    )
}

/// Closes 2026 and reopens it.
fn closing_and_reopening(ledger: &SteppedLedger) -> Task {
    task("close and reopen", ledger, |ledger| async move {
        close(&ledger).await?;
        let (alice, tenant) = (alice(), tenant(TENANT_A));
        accept(
            reopen_fiscal_year(&ledger, &alice, &tenant, year(2026), at(4)).await,
            |_| false,
        )
    })
}

async fn close(ledger: &SteppedLedger) -> Verdict {
    let (alice, tenant) = (alice(), tenant(TENANT_A));
    accept(
        close_fiscal_year(ledger, &alice, &tenant, year(2026), at(3)).await,
        |_| false,
    )
}

async fn send(
    ledger: &SteppedLedger,
    id: TransactionId,
    content: ContentInput,
) -> Result<NamedTransaction, WriteTransactionError> {
    record_transaction(ledger, &alice(), &tenant(TENANT_A), id, content, at(5)).await
}

/// Records a transaction naming a partner, while the partner is renamed and
/// deleted and another takes its name.
fn a_reference_while_its_partner_changes(mutation: Option<Mutation>) -> Run {
    use WriteTransactionError as E;
    let ledger = ledger();
    now(add_partner(&ledger, "p-1"));
    let name = now(books(&ledger).partner(&partner("p-1")))
        .unwrap()
        .unwrap()
        .value
        .name;
    let ledger = stepped(ledger, mutation);
    Run {
        invariant: sound_books(&ledger.ledger),
        tasks: vec![
            task("record", &ledger, |ledger| async move {
                let content = naming(&["p-1"], supplies(day(2026, 1, 15), 7));
                accept(send(&ledger, transaction_id(1), content).await, |refusal| {
                    matches!(refusal, E::PartnerNotFound(_))
                })
            }),
            task("delete", &ledger, |ledger| async move {
                let id = partner("p-1");
                accept(
                    delete_partner(&ledger, &alice(), &tenant(TENANT_A), id).await,
                    |refusal| {
                        use ChangePartnerError as E;
                        matches!(refusal, E::InUse(_) | E::Conflict(_))
                    },
                )
            }),
            task("rename", &ledger, |ledger| async move {
                let (id, name) = (partner("p-1"), Name::new("改名後").unwrap());
                accept(
                    rename_partner(&ledger, &alice(), &tenant(TENANT_A), id, name).await,
                    |refusal| {
                        use ChangePartnerError as E;
                        matches!(refusal, E::NotFound(_) | E::InUse(_) | E::Conflict(_))
                    },
                )
            }),
            task("create", &ledger, |ledger| async move {
                accept(
                    create_partner(&ledger, &alice(), &tenant(TENANT_A), partner("p-2"), name)
                        .await,
                    |refusal| matches!(refusal, CreatePartnerError::NameTaken(_)),
                )
            }),
        ],
    }
}

/// Judges sending transaction 1 again: refusing it is wrong once it is
/// stored, and an answer names everything the transaction does.
fn judge_resend(
    ledger: &InMemoryLedger,
    result: Result<NamedTransaction, WriteTransactionError>,
) -> Verdict {
    let NamedTransaction { transaction, names } = match result {
        Ok(named) => named,
        Err(refusal) => {
            let stored = now(books(ledger).transaction(&transaction_id(1))).unwrap();
            return match stored {
                Some(_) => Err(format!("refused though stored: {refusal:?}")),
                None => Ok(()),
            };
        }
    };
    let references = transaction.current().content.own_references();
    let named = references
        .account_titles
        .iter()
        .all(|id| names.account_titles.contains_key(id))
        && references
            .partners
            .iter()
            .all(|id| names.partners.contains_key(id));
    if named {
        Ok(())
    } else {
        Err("the answer leaves a reference unnamed".to_owned())
    }
}

#[test]
fn concurrent_writes_and_a_closing_keep_the_books_sound() {
    assert_holds(|| {
        over_two_years(None, |ledger| {
            vec![deleting(ledger), recording(ledger), closing(ledger)]
        })
    });
}

#[test]
fn a_move_between_years_while_another_transaction_is_recorded_keeps_the_books_sound() {
    assert_holds(|| over_two_years(None, |ledger| vec![moving(ledger), recording(ledger)]));
}

#[test]
fn a_write_while_its_fiscal_year_is_closed_and_reopened_keeps_the_books_sound() {
    for write in [moving, deleting, recording] {
        assert_holds(|| {
            over_two_years(None, |ledger| {
                vec![write(ledger), closing_and_reopening(ledger)]
            })
        });
    }
}

#[test]
fn a_write_that_skips_the_fiscal_year_check_is_caught() {
    let mutation = Some(Mutation::SkipFiscalYearCheck);
    for write in [moving, deleting, recording] {
        let violation =
            violation(|| over_two_years(mutation, |ledger| vec![write(ledger), closing(ledger)]));
        assert!(
            violation.reason.contains("closed fiscal year"),
            "{violation}"
        );
    }
}

#[test]
fn a_partner_changing_while_a_transaction_names_it_keeps_the_books_sound() {
    assert_holds(|| a_reference_while_its_partner_changes(None));
}

#[test]
fn a_write_that_skips_the_reference_counts_is_caught() {
    let violation =
        violation(|| a_reference_while_its_partner_changes(Some(Mutation::SkipReferenceCounts)));
    assert!(violation.reason.contains("partners in use"), "{violation}");
}

#[test]
fn only_one_of_two_changes_based_on_one_revision_is_written() {
    use WriteTransactionError as E;
    assert_holds(|| {
        let ledger = ledger();
        now(add_partner(&ledger, "p-1"));
        now(record(
            &ledger,
            naming(&["p-1"], supplies(day(2026, 1, 15), 100)),
        ))
        .unwrap();
        let ledger = stepped(ledger, None);
        let written = Rc::new(Cell::new(0));
        let judge = |written: Rc<Cell<u32>>| {
            move |result: Result<NamedTransaction, E>| {
                written.set(written.get() + u32::from(result.is_ok()));
                accept(result, |refusal| {
                    matches!(refusal, E::StaleRevision(_) | E::Deleted(_))
                })?;
                if written.get() == 1 {
                    Ok(())
                } else {
                    Err(format!("{} changes were written", written.get()))
                }
            }
        };
        let (judge_update, judge_delete) = (judge(Rc::clone(&written)), judge(written));
        let (id, base) = (transaction_id(1), RevisionNumber::FIRST);
        Run {
            invariant: sound_books(&ledger.ledger),
            tasks: vec![
                task("update", &ledger, |ledger| {
                    let id = id.clone();
                    async move {
                        let content = supplies(day(2026, 2, 1), 5);
                        let (alice, tenant) = (alice(), tenant(TENANT_A));
                        judge_update(
                            update_transaction(&ledger, &alice, &tenant, id, base, content, at(2))
                                .await,
                        )
                    }
                }),
                task("delete", &ledger, |ledger| async move {
                    let (alice, tenant) = (alice(), tenant(TENANT_A));
                    judge_delete(
                        delete_transaction(&ledger, &alice, &tenant, id, base, at(3)).await,
                    )
                }),
            ],
        }
    });
}

#[test]
fn a_transaction_sent_twice_is_never_refused_once_stored_while_its_year_closes() {
    assert_holds(|| {
        let ledger = stepped(ledger(), None);
        let send = |name| {
            task(name, &ledger, |ledger| async move {
                let content = supplies(day(2026, 1, 15), 7);
                let sent = send(&ledger, transaction_id(1), content).await;
                judge_resend(&ledger.ledger, sent)
            })
        };
        Run {
            invariant: sound_books(&ledger.ledger),
            tasks: vec![send("send"), send("resend"), closing(&ledger)],
        }
    });
}

#[test]
fn a_stored_transaction_sent_again_is_returned_while_its_account_title_is_deleted() {
    assert_holds(|| {
        let ledger = ledger();
        let title = now(add_books(&ledger));
        let line = journal(title.clone(), id_of("現金"), 7);
        let content = input(day(2026, 1, 15), vec![line]);
        resend_while_deleting(ledger, content, |ledger| async move {
            let (alice, tenant) = (alice(), tenant(TENANT_A));
            accept(
                delete_account_title(&ledger, &alice, &tenant, title).await,
                |_| false,
            )
        })
    });
}

#[test]
fn a_stored_transaction_sent_again_is_returned_while_its_partner_is_deleted() {
    assert_holds(|| {
        let ledger = ledger();
        let id = now(add_partner(&ledger, "p-1"));
        let content = naming(&["p-1"], supplies(day(2026, 1, 15), 7));
        resend_while_deleting(ledger, content, |ledger| async move {
            let (alice, tenant) = (alice(), tenant(TENANT_A));
            accept(delete_partner(&ledger, &alice, &tenant, id).await, |_| {
                false
            })
        })
    });
}

#[test]
fn a_stored_transaction_sent_again_is_returned_while_its_tag_is_deleted() {
    assert_holds(|| {
        let ledger = ledger();
        let id = now(add_tag(&ledger, "g-1"));
        let content = ContentInput {
            tags: BTreeSet::from([id.clone()]),
            ..supplies(day(2026, 1, 15), 7)
        };
        resend_while_deleting(ledger, content, |ledger| async move {
            let (alice, tenant) = (alice(), tenant(TENANT_A));
            accept(delete_tag(&ledger, &alice, &tenant, id).await, |_| false)
        })
    });
}

#[test]
fn a_stored_transaction_sent_again_is_returned_while_its_supporting_document_is_deleted() {
    assert_holds(|| {
        let ledger = ledger();
        let id = now(add_document(&ledger, "d-1"));
        let content = ContentInput {
            supporting_documents: BTreeSet::from([id.clone()]),
            ..supplies(day(2026, 1, 15), 7)
        };
        resend_while_deleting(ledger, content, |ledger| async move {
            let (alice, tenant) = (alice(), tenant(TENANT_A));
            accept(
                delete_supporting_document(&ledger, &alice, &tenant, id).await,
                |_| false,
            )
        })
    });
}

/// Sends transaction 1, already stored with `content`, again while an update
/// drops what it names and `delete` then deletes that.
fn resend_while_deleting<F: Future<Output = Verdict> + 'static>(
    ledger: InMemoryLedger,
    content: ContentInput,
    delete: impl FnOnce(SteppedLedger) -> F + 'static,
) -> Run {
    now(record(&ledger, content.clone())).unwrap();
    let ledger = stepped(ledger, None);
    Run {
        invariant: sound_books(&ledger.ledger),
        tasks: vec![
            task("resend", &ledger, |ledger| async move {
                let sent = send(&ledger, transaction_id(1), content).await;
                judge_resend(&ledger.ledger, sent)
            }),
            task("delete", &ledger, |ledger| async move {
                let (alice, tenant) = (alice(), tenant(TENANT_A));
                let (id, base) = (transaction_id(1), RevisionNumber::FIRST);
                let other = supplies(day(2026, 1, 15), 8);
                accept(
                    update_transaction(&ledger, &alice, &tenant, id, base, other, at(2)).await,
                    |_| false,
                )?;
                delete(ledger).await
            }),
        ],
    }
}

/// Reads balances with `read` while an account title is added and booked to.
fn balances_while_an_account_title_is_added<F: Future<Output = Verdict> + 'static>(
    read: impl FnOnce(SteppedLedger) -> F,
) -> Run {
    let ledger = stepped(ledger(), None);
    Run {
        invariant: sound_books(&ledger.ledger),
        tasks: vec![
            task("read", &ledger, read),
            task("write", &ledger, |ledger| async move {
                let id: AccountTitleId = "expense_own-1".parse().unwrap();
                let name = Name::new("書籍代").unwrap();
                let (line, tax) = ("otherExpenses", Some(TaxCategory::Taxable10));
                let (alice, tenant) = (alice(), tenant(TENANT_A));
                accept(
                    add_account_title(&ledger, &alice, &tenant, id.clone(), name, line, tax).await,
                    |_| false,
                )?;
                let line = journal(id, id_of("現金"), 7);
                let content = input(day(2026, 1, 15), vec![line]);
                accept(send(&ledger, transaction_id(1), content).await, |_| false)
            }),
        ],
    }
}

#[test]
fn a_trial_balance_is_read_while_an_account_title_is_added_and_booked_to() {
    assert_holds(|| {
        balances_while_an_account_title_is_added(|ledger| async move {
            let read = get_trial_balance(&ledger, &alice(), &tenant(TENANT_A), year(2026)).await;
            if let Ok(balance) = &read
                && balance.totals.debit != balance.totals.credit
            {
                return Err(format!("the trial balance does not balance: {balance:?}"));
            }
            accept(read, |_| false)
        })
    });
}

#[test]
fn a_general_ledger_is_read_while_an_account_title_is_added_and_booked_to() {
    assert_holds(|| {
        balances_while_an_account_title_is_added(|ledger| async move {
            let (alice, tenant, cash) = (alice(), tenant(TENANT_A), id_of("現金"));
            accept(
                get_general_ledger(&ledger, &alice, &tenant, year(2026), cash).await,
                |_| false,
            )
        })
    });
}
