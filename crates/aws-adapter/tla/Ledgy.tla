------------------------------- MODULE Ledgy -------------------------------
(* The condition expressions with which aws-adapter keeps the books
   consistent, checked against every interleaving of a few concurrent writes.

   Each action below is one TransactWriteItems call: its conditions and its
   effect, atomically. A comment on it names the Rust code it stands for.
   Nothing keeps the two in step, so change this model together with a
   condition expression and run check.sh.

   A usecase reads before it writes, and other writes may come in between. The
   model has no reads. Instead a write may carry anything that was ever
   current: a revision, a number of closing records, or a name. That covers
   every stale read.

   A Check constant set to FALSE drops one condition from the design. check.sh
   drops each in turn and expects a violation, which shows that the condition
   is needed and that the model would notice its absence.

   Left out: amounts and account titles (a fiscal year's summary only counts
   its live transactions), the consumption tax method in
   fiscal_years::UNCHANGED, uploads (a put like Register that no other write
   depends on), and reads that see a state in the middle of a change. *)
EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS
  Items,        \* own items of one kind: account titles, partners, or tags
  Names,        \* the names they may have
  Docs,         \* supporting documents
  Txs,          \* transactions
  Years,        \* fiscal years
  None,
  MaxRev,       \* the most revisions a transaction gets
  MaxClosings,  \* the most closing records a fiscal year gets
  LoseResponse, \* whether the response to an applied write may be lost
  CheckYear,    \* transactions.rs: fiscal_years::UNCHANGED on each year
  CheckRefs,    \* own.rs, lib.rs: refs = :zero
  CheckLock,    \* own.rs: LOCK_FREE
  CheckBase,    \* transactions.rs: see Based
  CheckName,    \* own.rs: #name = :name
  Token         \* own.rs transact: a resend carries a ClientRequestToken

VARIABLES
  item,         \* None, or an own item's name and whether it is deleted
  doc,          \* "unregistered", "live", or "deleted"
  refs,         \* the refs attribute of each own item and document
  lock,         \* None, or the name lock's holder and whether it is released
  hist,         \* each transaction's revisions
  dead,         \* whether each transaction is deleted
  closings,     \* each year's number of closing records, or Absent
  sums,         \* the number of live transactions summarized in each year
  lost,         \* None, or an applied call whose response was lost
  misreported   \* whether an applied call was reported as refused

vars == <<item, doc, refs, lock, hist, dead, closings, sums, lost, misreported>>
sdk == <<lost, misreported>>

Things == Items \cup Docs
Content == [year : Years, uses : SUBSET Things]
Absent == -1
Bool(b) == IF b THEN 1 ELSE 0

\* TLC splits a disjunction inside an action into separate successors, so a
\* condition that is a value is written with IF rather than \/.
Live(x) == IF x \in Docs THEN doc[x] = "live"
           ELSE IF item[x] = None THEN FALSE ELSE ~item[x].deleted
Closed(y) == closings[y] > 0 /\ closings[y] % 2 = 1

Init ==
  /\ item = [i \in Items |-> None]
  /\ doc = [d \in Docs |-> "unregistered"]
  /\ refs = [x \in Things |-> 0]
  /\ lock = [n \in Names |-> None]
  /\ hist = [t \in Txs |-> <<>>]
  /\ dead = [t \in Txs |-> FALSE]
  /\ closings = [y \in Years |-> Absent]
  /\ sums = [y \in Years |-> 0]
  /\ lost = None
  /\ misreported = FALSE

-----------------------------------------------------------------------------
(* Own items: own.rs *)

Held(i) == [holder |-> i, released |-> FALSE]
Release(l, n) ==
  [l EXCEPT ![n] = IF @ = None THEN None ELSE [@ EXCEPT !.released = TRUE]]

\* LOCK_FREE: attribute_not_exists(sk) OR released = :true
LockFree(n) == IF ~CheckLock \/ lock[n] = None THEN TRUE ELSE lock[n].released

\* UNCHANGED_AND_UNUSED: #name = :name AND deleted = :false AND refs = :zero
Unused(i, name) ==
  /\ Live(i)
  /\ CheckName => item[i].name = name
  /\ CheckRefs => refs[i] = 0

\* DynamoDbBooks::add
Add(i, name) ==
  /\ item[i] = None
  /\ LockFree(name)
  /\ item' = [item EXCEPT ![i] = [name |-> name, deleted |-> FALSE]]
  /\ lock' = [lock EXCEPT ![name] = Held(i)]
  /\ UNCHANGED <<doc, refs, hist, dead, closings, sums, sdk>>

\* DynamoDbBooks::rename
Rename(i, old, new) ==
  /\ old # new
  /\ Unused(i, old)
  /\ LockFree(new)
  /\ item' = [item EXCEPT ![i].name = new]
  /\ lock' = Release([lock EXCEPT ![new] = Held(i)], old)
  /\ UNCHANGED <<doc, refs, hist, dead, closings, sums, sdk>>

\* DynamoDbBooks::delete
Delete(i, name) ==
  /\ Unused(i, name)
  /\ item' = [item EXCEPT ![i].deleted = TRUE]
  /\ lock' = Release(lock, name)
  /\ UNCHANGED <<doc, refs, hist, dead, closings, sums, sdk>>

-----------------------------------------------------------------------------
(* Transactions: transactions.rs *)

\* The put of the transaction's item on revision = :base, or on
\* attribute_not_exists(sk) when base is 0, and the put of revision base + 1
\* on attribute_not_exists(sk). Either refuses a stale base on its own, so
\* CheckBase = FALSE drops both.
Based(t, base) ==
  /\ base = 0 => hist[t] = <<>>
  /\ IF CheckBase THEN base = Len(hist[t]) ELSE base <= Len(hist[t])

\* The condition check of a year on fiscal_years::UNCHANGED. The usecase read
\* the year open, so with an even number of closing records.
YearUnchanged(y) ==
  \E read \in 0..closings[y] :
    read % 2 = 0 /\ (CheckYear => read = closings[y])

\* DynamoDbBooks::write. Appends a revision based on revision `base`, with 0
\* creating the transaction. Its references and summary deltas are the
\* difference to revision `base`.
Write(t, base, next, delete) ==
  LET prev  == IF base = 0 THEN None ELSE hist[t][base]
      new   == IF delete THEN prev ELSE next
      years == {new.year} \cup (IF base = 0 THEN {} ELSE {prev.year})
      was   == IF base = 0 THEN {} ELSE prev.uses
      will  == IF delete THEN {} ELSE new.uses
  IN
  /\ Len(hist[t]) < MaxRev
  \* The usecase refuses to change a transaction it read as deleted.
  /\ base > 0 => ~(dead[t] /\ base = Len(hist[t]))
  /\ Based(t, base)
  /\ \A y \in years : YearUnchanged(y)
  \* DynamoDbBooks::count: deleted = :false
  /\ \A x \in (will \ was) \cup (was \ will) : Live(x)
  /\ hist' = [hist EXCEPT ![t] = Append(@, new)]
  /\ dead' = [dead EXCEPT ![t] = delete]
  /\ refs' = [x \in Things |->
                refs[x] + Bool(x \in will \ was) - Bool(x \in was \ will)]
  /\ sums' = [y \in Years |->
                sums[y] + Bool(~delete /\ new.year = y)
                        - Bool(base > 0 /\ prev.year = y)]
  /\ UNCHANGED <<item, doc, lock, closings, sdk>>

-----------------------------------------------------------------------------
(* Writes of a single item: lib.rs *)

\* A call is a record: what it does, to which key, and the number of closing
\* records it read, which only CloseOrReopen uses.
Calls ==
  [do : {"createYear"}, key : Years, read : {0}]
  \cup [do : {"closeOrReopen"}, key : Years, read : 0..(MaxClosings - 1)]
  \cup [do : {"register", "deleteDoc"}, key : Docs, read : {0}]

Holds(call) ==
  CASE call.do = "createYear" -> closings[call.key] = Absent
       \* The half of fiscal_years::UNCHANGED that counts closing records.
    [] call.do = "closeOrReopen" -> closings[call.key] = call.read
    [] call.do = "register" -> doc[call.key] = "unregistered"
       \* deleted = :false AND refs = :zero
    [] call.do = "deleteDoc" ->
         Live(call.key) /\ (CheckRefs => refs[call.key] = 0)

Apply(call) ==
  /\ CASE call.do = "createYear" ->
            closings' = [closings EXCEPT ![call.key] = 0] /\ UNCHANGED doc
       [] call.do = "closeOrReopen" ->
            closings' = [closings EXCEPT ![call.key] = @ + 1] /\ UNCHANGED doc
       [] call.do = "register" ->
            doc' = [doc EXCEPT ![call.key] = "live"] /\ UNCHANGED closings
       [] call.do = "deleteDoc" ->
            doc' = [doc EXCEPT ![call.key] = "deleted"] /\ UNCHANGED closings
  /\ UNCHANGED <<item, refs, lock, hist, dead, sums>>

\* DynamoDbBooks::put_new and update_one. The first attempt is applied, and
\* its response arrives or is lost. An attempt that DynamoDB never applied
\* changes nothing, so its resend is just a first attempt.
Send(call) ==
  /\ Holds(call)
  /\ Apply(call)
  /\ lost' \in {lost} \cup (IF LoseResponse /\ lost = None THEN {call} ELSE {})
  /\ UNCHANGED misreported

\* The SDK resends the call whose response was lost. DynamoDB answers a token
\* it has applied with success. Without one it evaluates the condition again,
\* and the caller hears that the write was refused if it fails. The calls in
\* the sections above always had a token, so their resends change nothing.
Resend ==
  /\ lost # None
  /\ lost' = None
  /\ IF Token
     THEN UNCHANGED <<item, doc, refs, lock, hist, dead, closings, sums, misreported>>
     ELSE IF Holds(lost)
          THEN Apply(lost) /\ UNCHANGED misreported
          ELSE /\ misreported' = TRUE
               /\ UNCHANGED <<item, doc, refs, lock, hist, dead, closings, sums>>

-----------------------------------------------------------------------------

Next ==
  \/ \E i \in Items, n \in Names : Add(i, n) \/ Delete(i, n)
  \/ \E i \in Items, old, new \in Names : Rename(i, old, new)
  \/ \E t \in Txs, base \in 0..MaxRev, c \in Content : Write(t, base, c, FALSE)
  \/ \E t \in Txs : \E base \in 1..Len(hist[t]) : Write(t, base, None, TRUE)
  \/ \E call \in Calls : Send(call)
  \/ Resend

Spec == Init /\ [][Next]_vars

Symmetry ==
  Permutations(Items) \cup Permutations(Names) \cup Permutations(Docs)
  \cup Permutations(Txs) \cup Permutations(Years)

-----------------------------------------------------------------------------
(* What the conditions must guarantee *)

LiveTx(t) == hist[t] # <<>> /\ ~dead[t]
Current(t) == hist[t][Len(hist[t])]

\* No two own items that are not deleted share a name.
UniqueNames ==
  \A i, j \in Items : i # j /\ Live(i) /\ Live(j) => item[i].name # item[j].name

\* An own item that is not deleted holds the lock of its name.
LocksHeld == \A i \in Items : Live(i) => lock[item[i].name] = Held(i)

\* refs counts the live transactions whose current revision references it.
RefsExact ==
  \A x \in Things :
    refs[x] = Cardinality({t \in Txs : LiveTx(t) /\ x \in Current(t).uses})

\* A live transaction references nothing deleted or unregistered.
NoDangling == \A t \in Txs : LiveTx(t) => \A x \in Current(t).uses : Live(x)

\* The summaries match the live transactions.
SumsExact ==
  \A y \in Years :
    sums[y] = Cardinality({t \in Txs : LiveTx(t) /\ Current(t).year = y})

\* A write reported as refused was not applied, as ConflictError says.
RefusedMeansUnwritten == ~misreported

\* A closed year's summary and transactions do not change.
Frozen ==
  [][\A y \in Years : Closed(y) =>
       /\ sums'[y] = sums[y]
       /\ \A t \in Txs : hist'[t] # hist[t] =>
            /\ Current(t)'.year # y
            /\ hist[t] # <<>> => Current(t).year # y]_vars

\* No revision is changed or removed.
AppendOnly ==
  [][\A t \in Txs : SubSeq(hist'[t], 1, Len(hist[t])) = hist[t]]_vars
=============================================================================
