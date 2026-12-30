------------------------- MODULE ConditionalWrites -------------------------
EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS
  Items,
  Names,
  Docs,
  Txs,
  Years,
  None,
  MaxRev,
  MaxClosingRecords

VARIABLES
  item,
  uploaded,
  doc,
  refs,
  lock,
  hist,
  dead,
  closingRecords,
  liveTxCounts

vars == <<item, uploaded, doc, refs, lock, hist, dead, closingRecords, liveTxCounts>>

Things == Items \cup Docs
Content == [year : Years, uses : SUBSET Things]
Bool(b) == IF b THEN 1 ELSE 0

\* TLC splits a disjunction inside an action into separate successors, so a
\* condition that is a value is written with IF rather than \/.
Live(x) == IF x \in Docs THEN doc[x] = "live"
           ELSE IF item[x] = None THEN FALSE ELSE ~item[x].deleted
OpenAfter(records) ==
  IF records = <<>> THEN TRUE ELSE records[Len(records)] = "reopen"
Closed(y) ==
  IF closingRecords[y] = None THEN FALSE ELSE ~OpenAfter(closingRecords[y])

Init ==
  /\ item = [i \in Items |-> None]
  /\ uploaded = [d \in Docs |-> FALSE]
  /\ doc = [d \in Docs |-> "unregistered"]
  /\ refs = [x \in Things |-> 0]
  /\ lock = [n \in Names |-> None]
  /\ hist = [t \in Txs |-> <<>>]
  /\ dead = [t \in Txs |-> FALSE]
  /\ closingRecords = [y \in Years |-> None]
  /\ liveTxCounts = [y \in Years |-> 0]

-----------------------------------------------------------------------------
Held(i) == [holder |-> i, released |-> FALSE]
Release(l, n) ==
  [l EXCEPT ![n] = IF @ = None THEN None ELSE [@ EXCEPT !.released = TRUE]]

LockFree(n) == IF lock[n] = None THEN TRUE ELSE lock[n].released

UnchangedAndUnused(i, name) ==
  /\ Live(i)
  /\ item[i].name = name
  /\ refs[i] = 0

AddOwnItem(i, name) ==
  /\ item[i] = None
  /\ LockFree(name)
  /\ item' = [item EXCEPT ![i] = [name |-> name, deleted |-> FALSE]]
  /\ lock' = [lock EXCEPT ![name] = Held(i)]
  /\ UNCHANGED <<uploaded, doc, refs, hist, dead, closingRecords, liveTxCounts>>

RenameOwnItem(i, old, new) ==
  /\ old # new
  /\ UnchangedAndUnused(i, old)
  /\ LockFree(new)
  /\ item' = [item EXCEPT ![i].name = new]
  /\ lock' = Release([lock EXCEPT ![new] = Held(i)], old)
  /\ UNCHANGED <<uploaded, doc, refs, hist, dead, closingRecords, liveTxCounts>>

DeleteOwnItem(i, name) ==
  /\ UnchangedAndUnused(i, name)
  /\ item' = [item EXCEPT ![i].deleted = TRUE]
  /\ lock' = Release(lock, name)
  /\ UNCHANGED <<uploaded, doc, refs, hist, dead, closingRecords, liveTxCounts>>

-----------------------------------------------------------------------------
BaseIsCurrent(t, base) == base = Len(hist[t])
NextRevisionNotExists(t, base) == base + 1 \notin DOMAIN hist[t]

ClosingRecordsUnchanged(y) ==
  /\ closingRecords[y] # None
  /\ \E count \in 0..Len(closingRecords[y]) :
       /\ OpenAfter(SubSeq(closingRecords[y], 1, count))
       /\ count = Len(closingRecords[y])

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
  /\ base <= Len(hist[t])
  /\ BaseIsCurrent(t, base)
  /\ NextRevisionNotExists(t, base)
  /\ \A y \in years : ClosingRecordsUnchanged(y)
  /\ \A x \in (will \ was) \cup (was \ will) : Live(x)
  /\ hist' = [hist EXCEPT ![t] = Append(@, new)]
  /\ dead' = [dead EXCEPT ![t] = delete]
  /\ refs' = [x \in Things |->
                refs[x] + Bool(x \in will \ was) - Bool(x \in was \ will)]
  /\ liveTxCounts' = [y \in Years |->
                liveTxCounts[y] + Bool(~delete /\ new.year = y)
                        - Bool(base > 0 /\ prev.year = y)]
  /\ UNCHANGED <<item, uploaded, doc, lock, closingRecords>>

-----------------------------------------------------------------------------
CreateFiscalYear(y) ==
  /\ closingRecords[y] = None
  /\ closingRecords' = [closingRecords EXCEPT ![y] = <<>>]
  /\ UNCHANGED <<item, uploaded, doc, refs, lock, hist, dead, liveTxCounts>>

UpdateFiscalYear(y, count) ==
  /\ closingRecords[y] # None
  /\ count \in 0..Len(closingRecords[y])
  /\ count < MaxClosingRecords
  /\ count = Len(closingRecords[y])
  /\ LET read == SubSeq(closingRecords[y], 1, count)
     IN closingRecords' = [closingRecords EXCEPT ![y] =
          Append(read, IF OpenAfter(read) THEN "close" ELSE "reopen")]
  /\ UNCHANGED <<item, uploaded, doc, refs, lock, hist, dead, liveTxCounts>>

AddUpload(d) ==
  /\ ~uploaded[d]
  /\ uploaded' = [uploaded EXCEPT ![d] = TRUE]
  /\ UNCHANGED <<item, doc, refs, lock, hist, dead, closingRecords, liveTxCounts>>

AddSupportingDocument(d) ==
  /\ uploaded[d]
  /\ doc[d] = "unregistered"
  /\ doc' = [doc EXCEPT ![d] = "live"]
  /\ UNCHANGED <<item, uploaded, refs, lock, hist, dead, closingRecords, liveTxCounts>>

DeleteSupportingDocument(d) ==
  /\ Live(d)
  /\ refs[d] = 0
  /\ doc' = [doc EXCEPT ![d] = "deleted"]
  /\ UNCHANGED <<item, uploaded, refs, lock, hist, dead, closingRecords, liveTxCounts>>

-----------------------------------------------------------------------------
Next ==
  \/ \E i \in Items, n \in Names : AddOwnItem(i, n) \/ DeleteOwnItem(i, n)
  \/ \E i \in Items, old, new \in Names : RenameOwnItem(i, old, new)
  \/ \E t \in Txs, base \in 0..MaxRev, c \in Content : WriteTransaction(t, base, c, FALSE)
  \/ \E t \in Txs : \E base \in 1..Len(hist[t]) : WriteTransaction(t, base, None, TRUE)
  \/ \E y \in Years : CreateFiscalYear(y)
  \/ \E y \in Years, count \in 0..MaxClosingRecords : UpdateFiscalYear(y, count)
  \/ \E d \in Docs :
       AddUpload(d) \/ AddSupportingDocument(d) \/ DeleteSupportingDocument(d)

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

LiveTxCountsExact ==
  \A y \in Years :
    liveTxCounts[y] = Cardinality({t \in Txs : LiveTx(t) /\ Current(t).year = y})

Frozen ==
  [][\A y \in Years : Closed(y) =>
       /\ liveTxCounts'[y] = liveTxCounts[y]
       /\ \A t \in Txs : hist'[t] # hist[t] =>
            /\ Current(t)'.year # y
            /\ hist[t] # <<>> => Current(t).year # y]_vars

AppendOnly ==
  [][/\ \A t \in Txs : SubSeq(hist'[t], 1, Len(hist[t])) = hist[t]
     /\ \A y \in Years : closingRecords[y] # None =>
          /\ Len(closingRecords'[y]) >= Len(closingRecords[y])
          /\ SubSeq(closingRecords'[y], 1, Len(closingRecords[y])) = closingRecords[y]]_vars
=============================================================================
