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
  MaxClosingRecords,
  LoseResponse,
  CheckClosingRecords,
  CheckRefs,
  CheckLock,
  CheckBaseIsCurrent,
  CheckNextRevisionNotExists,
  CheckName,
  ResendsCarryToken

VARIABLES
  item,
  uploaded,
  doc,
  refs,
  lock,
  hist,
  dead,
  closingRecords,
  liveTxCounts,
  lost,
  misreported

vars == <<item, uploaded, doc, refs, lock, hist, dead, closingRecords, liveTxCounts, lost, misreported>>
sdk == <<lost, misreported>>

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
  /\ lost = None
  /\ misreported = FALSE

-----------------------------------------------------------------------------
Held(i) == [holder |-> i, released |-> FALSE]
Release(l, n) ==
  [l EXCEPT ![n] = IF @ = None THEN None ELSE [@ EXCEPT !.released = TRUE]]

LockFree(n) == IF ~CheckLock \/ lock[n] = None THEN TRUE ELSE lock[n].released

UnchangedAndUnused(i, name) ==
  /\ Live(i)
  /\ CheckName => item[i].name = name
  /\ CheckRefs => refs[i] = 0

AddOwnItem(i, name) ==
  /\ item[i] = None
  /\ LockFree(name)
  /\ item' = [item EXCEPT ![i] = [name |-> name, deleted |-> FALSE]]
  /\ lock' = [lock EXCEPT ![name] = Held(i)]
  /\ UNCHANGED <<uploaded, doc, refs, hist, dead, closingRecords, liveTxCounts, sdk>>

RenameOwnItem(i, old, new) ==
  /\ old # new
  /\ UnchangedAndUnused(i, old)
  /\ LockFree(new)
  /\ item' = [item EXCEPT ![i].name = new]
  /\ lock' = Release([lock EXCEPT ![new] = Held(i)], old)
  /\ UNCHANGED <<uploaded, doc, refs, hist, dead, closingRecords, liveTxCounts, sdk>>

DeleteOwnItem(i, name) ==
  /\ UnchangedAndUnused(i, name)
  /\ item' = [item EXCEPT ![i].deleted = TRUE]
  /\ lock' = Release(lock, name)
  /\ UNCHANGED <<uploaded, doc, refs, hist, dead, closingRecords, liveTxCounts, sdk>>

-----------------------------------------------------------------------------
BaseIsCurrent(t, base) == base = Len(hist[t])
NextRevisionNotExists(t, base) == base + 1 \notin DOMAIN hist[t]

ClosingRecordsUnchanged(y) ==
  /\ closingRecords[y] # None
  /\ \E count \in 0..Len(closingRecords[y]) :
       /\ OpenAfter(SubSeq(closingRecords[y], 1, count))
       /\ CheckClosingRecords => count = Len(closingRecords[y])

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
  /\ CheckBaseIsCurrent => BaseIsCurrent(t, base)
  /\ CheckNextRevisionNotExists => NextRevisionNotExists(t, base)
  /\ \A y \in years : ClosingRecordsUnchanged(y)
  /\ \A x \in (will \ was) \cup (was \ will) : Live(x)
  /\ hist' = [hist EXCEPT ![t] = Append(@, new)]
  /\ dead' = [dead EXCEPT ![t] = delete]
  /\ refs' = [x \in Things |->
                refs[x] + Bool(x \in will \ was) - Bool(x \in was \ will)]
  /\ liveTxCounts' = [y \in Years |->
                liveTxCounts[y] + Bool(~delete /\ new.year = y)
                        - Bool(base > 0 /\ prev.year = y)]
  /\ UNCHANGED <<item, uploaded, doc, lock, closingRecords, sdk>>

-----------------------------------------------------------------------------
Calls ==
  [do : {"create_fiscal_year"}, key : Years, read : {0}]
  \cup [do : {"update_fiscal_year"}, key : Years, read : 0..(MaxClosingRecords - 1)]
  \cup [do : {"add_upload", "add_supporting_document", "delete_supporting_document"}, key : Docs, read : {0}]

Holds(call) ==
  CASE call.do = "create_fiscal_year" -> closingRecords[call.key] = None
    [] call.do = "update_fiscal_year" ->
         IF closingRecords[call.key] = None THEN FALSE
         ELSE Len(closingRecords[call.key]) = call.read
    [] call.do = "add_upload" -> ~uploaded[call.key]
    [] call.do = "add_supporting_document" -> doc[call.key] = "unregistered"
    [] call.do = "delete_supporting_document" ->
         Live(call.key) /\ (CheckRefs => refs[call.key] = 0)

Apply(call) ==
  /\ CASE call.do = "create_fiscal_year" ->
            closingRecords' = [closingRecords EXCEPT ![call.key] = <<>>] /\ UNCHANGED <<uploaded, doc>>
       [] call.do = "update_fiscal_year" ->
            /\ closingRecords' = [closingRecords EXCEPT ![call.key] =
                 Append(@, IF OpenAfter(@) THEN "close" ELSE "reopen")]
            /\ UNCHANGED <<uploaded, doc>>
       [] call.do = "add_upload" ->
            uploaded' = [uploaded EXCEPT ![call.key] = TRUE] /\ UNCHANGED <<doc, closingRecords>>
       [] call.do = "add_supporting_document" ->
            doc' = [doc EXCEPT ![call.key] = "live"] /\ UNCHANGED <<uploaded, closingRecords>>
       [] call.do = "delete_supporting_document" ->
            doc' = [doc EXCEPT ![call.key] = "deleted"] /\ UNCHANGED <<uploaded, closingRecords>>
  /\ UNCHANGED <<item, refs, lock, hist, dead, liveTxCounts>>

ReadAsNotUploaded(call) ==
  call.do = "add_supporting_document" /\ ~uploaded[call.key]

Send(call) ==
  /\ ~ReadAsNotUploaded(call)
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
     THEN UNCHANGED <<item, uploaded, doc, refs, lock, hist, dead, closingRecords, liveTxCounts, misreported>>
     ELSE IF Holds(lost)
          THEN Apply(lost) /\ UNCHANGED misreported
          ELSE /\ misreported' = TRUE
               /\ UNCHANGED <<item, uploaded, doc, refs, lock, hist, dead, closingRecords, liveTxCounts>>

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

LiveTxCountsExact ==
  \A y \in Years :
    liveTxCounts[y] = Cardinality({t \in Txs : LiveTx(t) /\ Current(t).year = y})

RefusedMeansUnwritten == ~misreported

Frozen ==
  [][\A y \in Years : Closed(y) =>
       /\ liveTxCounts'[y] = liveTxCounts[y]
       /\ \A t \in Txs : hist'[t] # hist[t] =>
            /\ Current(t)'.year # y
            /\ hist[t] # <<>> => Current(t).year # y]_vars

AppendOnly ==
  [][\A t \in Txs : SubSeq(hist'[t], 1, Len(hist[t])) = hist[t]]_vars
=============================================================================
