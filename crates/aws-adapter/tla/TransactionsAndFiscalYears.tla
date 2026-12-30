--------------------- MODULE TransactionsAndFiscalYears ---------------------
EXTENDS Integers, Sequences, TLC

CONSTANTS
  Txs,
  Years,
  None,
  MaxRevisions,
  MaxClosingRecords

VARIABLES
  revisionYears,
  deleted,
  closingRecords,
  liveTxCounts

vars == <<revisionYears, deleted, closingRecords, liveTxCounts>>

Bool(b) == IF b THEN 1 ELSE 0

OpenAfter(records) ==
  IF records = <<>> THEN TRUE ELSE records[Len(records)] = "reopen"
Closed(y) ==
  IF closingRecords[y] = None THEN FALSE ELSE ~OpenAfter(closingRecords[y])

Init ==
  /\ revisionYears = [t \in Txs |-> <<>>]
  /\ deleted = [t \in Txs |-> FALSE]
  /\ closingRecords = [y \in Years |-> None]
  /\ liveTxCounts = [y \in Years |-> 0]

-----------------------------------------------------------------------------
CreateFiscalYear(y) ==
  /\ closingRecords[y] = None
  /\ closingRecords' = [closingRecords EXCEPT ![y] = <<>>]
  /\ UNCHANGED <<revisionYears, deleted, liveTxCounts>>

UpdateFiscalYear(y) ==
  /\ closingRecords[y] # None
  /\ \E count \in 0..Len(closingRecords[y]) :
       LET read == SubSeq(closingRecords[y], 1, count) IN
       /\ count < MaxClosingRecords
       /\ count = Len(closingRecords[y])
       /\ closingRecords' = [closingRecords EXCEPT ![y] =
            Append(read, IF OpenAfter(read) THEN "close" ELSE "reopen")]
  /\ UNCHANGED <<revisionYears, deleted, liveTxCounts>>

-----------------------------------------------------------------------------
BaseIsCurrent(t, base) == base = Len(revisionYears[t])
NextRevisionNotExists(t, base) == base + 1 \notin DOMAIN revisionYears[t]

ReadOpenAndUnchanged(y) ==
  /\ closingRecords[y] # None
  /\ \E count \in 0..Len(closingRecords[y]) :
       /\ OpenAfter(SubSeq(closingRecords[y], 1, count))
       /\ count = Len(closingRecords[y])

ReadAsDeleted(t, base) ==
  base > 0 /\ deleted[t] /\ base = Len(revisionYears[t])

WriteTransaction(t, base, year, delete) ==
  LET read == SubSeq(revisionYears[t], 1, base)
      yearsBefore == IF base = 0 THEN {} ELSE {read[base]}
  IN
  /\ base < MaxRevisions
  /\ ~ReadAsDeleted(t, base)
  /\ BaseIsCurrent(t, base)
  /\ NextRevisionNotExists(t, base)
  /\ \A y \in yearsBefore \cup {year} : ReadOpenAndUnchanged(y)
  /\ revisionYears' = [revisionYears EXCEPT ![t] = Append(read, year)]
  /\ deleted' = [deleted EXCEPT ![t] = delete]
  /\ liveTxCounts' = [y \in Years |->
       liveTxCounts[y] + Bool(~delete /\ y = year) - Bool(y \in yearsBefore)]
  /\ UNCHANGED closingRecords

-----------------------------------------------------------------------------
Next ==
  \/ \E y \in Years : CreateFiscalYear(y) \/ UpdateFiscalYear(y)
  \/ \E t \in Txs : \E base \in 0..Len(revisionYears[t]) :
       \/ \E y \in Years : WriteTransaction(t, base, y, FALSE)
       \/ base > 0 /\ WriteTransaction(t, base, revisionYears[t][base], TRUE)

Spec == Init /\ [][Next]_vars

Symmetry == Permutations(Txs) \cup Permutations(Years)

-----------------------------------------------------------------------------
CurrentYears(t) ==
  IF revisionYears[t] = <<>> THEN {} ELSE {revisionYears[t][Len(revisionYears[t])]}

ClosedYearsAreFrozen ==
  [][\A y \in Years : Closed(y) =>
       /\ liveTxCounts'[y] = liveTxCounts[y]
       /\ \A t \in Txs : revisionYears'[t] # revisionYears[t] =>
            y \notin CurrentYears(t) \cup CurrentYears(t)']_vars

Extends(new, old) == Len(new) >= Len(old) /\ SubSeq(new, 1, Len(old)) = old

HistoryIsAppendOnly ==
  [][/\ \A t \in Txs : Extends(revisionYears'[t], revisionYears[t])
     /\ \A y \in Years : closingRecords[y] # None =>
          Extends(closingRecords'[y], closingRecords[y])]_vars
=============================================================================
