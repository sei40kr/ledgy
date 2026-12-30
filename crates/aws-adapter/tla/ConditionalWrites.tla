------------------------- MODULE ConditionalWrites -------------------------
(* The condition expressions of aws-adapter. Each action is one
   TransactWriteItems call:

     AddOwnItem, RenameOwnItem, DeleteOwnItem   own.rs add, rename, delete
       LockFree (CheckLock)                     LOCK_FREE
       Unused (CheckName, CheckRefs)            UNCHANGED_AND_UNUSED
     WriteTransaction                           transactions.rs write
       Based (CheckBase)                        revision = :base, and
                                                attribute_not_exists(sk) on
                                                the revision's item
       YearUnchanged (CheckYear)                fiscal_years::UNCHANGED
       Live                                     deleted = :false in count
     Send "createYear", "register"              lib.rs put_new
     Send "closeOrReopen"                       lib.rs update_fiscal_year
     Send "deleteDoc" (CheckRefs)               lib.rs delete_supporting_document
     Resend (ResendsCarryToken)                 own.rs transact

   There are no reads: a write may carry any value that was ever current,
   which covers every stale read. Left out are amounts, the consumption tax
   method, and uploads. *)
EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS
  Items,
  Names,
  Docs,
  Txs,
  Years,
  None,
  MaxRev,
  MaxClosings,
  LoseResponse,
  CheckYear,
  CheckRefs,
  CheckLock,
  CheckBase,
  CheckName,
  ResendsCarryToken

VARIABLES
  item,
  doc,
  refs,
  lock,
  hist,
  dead,
  closings,
  sums,
  lost,
  misreported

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
OpenAfter(records) == records % 2 = 0
Closed(y) == closings[y] > 0 /\ ~OpenAfter(closings[y])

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
Held(i) == [holder |-> i, released |-> FALSE]
Release(l, n) ==
  [l EXCEPT ![n] = IF @ = None THEN None ELSE [@ EXCEPT !.released = TRUE]]

LockFree(n) == IF ~CheckLock \/ lock[n] = None THEN TRUE ELSE lock[n].released

Unused(i, name) ==
  /\ Live(i)
  /\ CheckName => item[i].name = name
  /\ CheckRefs => refs[i] = 0

AddOwnItem(i, name) ==
  /\ item[i] = None
  /\ LockFree(name)
  /\ item' = [item EXCEPT ![i] = [name |-> name, deleted |-> FALSE]]
  /\ lock' = [lock EXCEPT ![name] = Held(i)]
  /\ UNCHANGED <<doc, refs, hist, dead, closings, sums, sdk>>

RenameOwnItem(i, old, new) ==
  /\ old # new
  /\ Unused(i, old)
  /\ LockFree(new)
  /\ item' = [item EXCEPT ![i].name = new]
  /\ lock' = Release([lock EXCEPT ![new] = Held(i)], old)
  /\ UNCHANGED <<doc, refs, hist, dead, closings, sums, sdk>>

DeleteOwnItem(i, name) ==
  /\ Unused(i, name)
  /\ item' = [item EXCEPT ![i].deleted = TRUE]
  /\ lock' = Release(lock, name)
  /\ UNCHANGED <<doc, refs, hist, dead, closings, sums, sdk>>

-----------------------------------------------------------------------------
Based(t, base) ==
  /\ base = 0 => hist[t] = <<>>
  /\ IF CheckBase THEN base = Len(hist[t]) ELSE base <= Len(hist[t])

YearUnchanged(y) ==
  \E read \in 0..closings[y] :
    OpenAfter(read) /\ (CheckYear => read = closings[y])

ReadAsDeleted(t, base) == base > 0 /\ dead[t] /\ base = Len(hist[t])

WriteTransaction(t, base, next, delete) ==
  LET prev  == IF base = 0 THEN None ELSE hist[t][base]
      new   == IF delete THEN prev ELSE next
      years == {new.year} \cup (IF base = 0 THEN {} ELSE {prev.year})
      was   == IF base = 0 THEN {} ELSE prev.uses
      will  == IF delete THEN {} ELSE new.uses
  IN
  /\ Len(hist[t]) < MaxRev
  /\ ~ReadAsDeleted(t, base)
  /\ Based(t, base)
  /\ \A y \in years : YearUnchanged(y)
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
Calls ==
  [do : {"createYear"}, key : Years, read : {0}]
  \cup [do : {"closeOrReopen"}, key : Years, read : 0..(MaxClosings - 1)]
  \cup [do : {"register", "deleteDoc"}, key : Docs, read : {0}]

Holds(call) ==
  CASE call.do = "createYear" -> closings[call.key] = Absent
    [] call.do = "closeOrReopen" -> closings[call.key] = call.read
    [] call.do = "register" -> doc[call.key] = "unregistered"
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

Send(call) ==
  /\ Holds(call)
  /\ Apply(call)
  /\ lost' \in {lost} \cup (IF LoseResponse /\ lost = None THEN {call} ELSE {})
  /\ UNCHANGED misreported

\* The SDK resends the call whose response was lost. DynamoDB answers a token
\* it has applied with success. Without one it evaluates the condition again,
\* and the caller hears that the write was refused if it fails.
Resend ==
  /\ lost # None
  /\ lost' = None
  /\ IF ResendsCarryToken
     THEN UNCHANGED <<item, doc, refs, lock, hist, dead, closings, sums, misreported>>
     ELSE IF Holds(lost)
          THEN Apply(lost) /\ UNCHANGED misreported
          ELSE /\ misreported' = TRUE
               /\ UNCHANGED <<item, doc, refs, lock, hist, dead, closings, sums>>

-----------------------------------------------------------------------------

Next ==
  \/ \E i \in Items, n \in Names : AddOwnItem(i, n) \/ DeleteOwnItem(i, n)
  \/ \E i \in Items, old, new \in Names : RenameOwnItem(i, old, new)
  \/ \E t \in Txs, base \in 0..MaxRev, c \in Content : WriteTransaction(t, base, c, FALSE)
  \/ \E t \in Txs : \E base \in 1..Len(hist[t]) : WriteTransaction(t, base, None, TRUE)
  \/ \E call \in Calls : Send(call)
  \/ Resend

Spec == Init /\ [][Next]_vars

Symmetry ==
  Permutations(Items) \cup Permutations(Names) \cup Permutations(Docs)
  \cup Permutations(Txs) \cup Permutations(Years)

-----------------------------------------------------------------------------
LiveTx(t) == hist[t] # <<>> /\ ~dead[t]
Current(t) == hist[t][Len(hist[t])]

UniqueNames ==
  \A i, j \in Items : i # j /\ Live(i) /\ Live(j) => item[i].name # item[j].name

LocksHeld == \A i \in Items : Live(i) => lock[item[i].name] = Held(i)

RefsExact ==
  \A x \in Things :
    refs[x] = Cardinality({t \in Txs : LiveTx(t) /\ x \in Current(t).uses})

NoDangling == \A t \in Txs : LiveTx(t) => \A x \in Current(t).uses : Live(x)

SumsExact ==
  \A y \in Years :
    sums[y] = Cardinality({t \in Txs : LiveTx(t) /\ Current(t).year = y})

RefusedMeansUnwritten == ~misreported

Frozen ==
  [][\A y \in Years : Closed(y) =>
       /\ sums'[y] = sums[y]
       /\ \A t \in Txs : hist'[t] # hist[t] =>
            /\ Current(t)'.year # y
            /\ hist[t] # <<>> => Current(t).year # y]_vars

AppendOnly ==
  [][\A t \in Txs : SubSeq(hist'[t], 1, Len(hist[t])) = hist[t]]_vars
=============================================================================
