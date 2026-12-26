------------------------------- MODULE Ledgy -------------------------------
(* The items and condition expressions of aws-adapter. A writer may carry any
   state that was ever current, so every stale read is covered. *)
EXTENDS Integers, Sequences, FiniteSets, TLC
CONSTANTS Items, Names, Txs, Years, None, MaxRev, MaxClosings,
          CheckYear, CheckRefs, CheckLock, CheckBase, CheckName
VARIABLES item, lock, hist, dead, closings, sums, refs
vars == <<item, lock, hist, dead, closings, sums, refs>>

Content == [year : Years, uses : SUBSET Items]
Live(i) == item[i] # None /\ ~item[i].deleted
LockFree(n) == IF ~CheckLock \/ lock[n] = None THEN TRUE ELSE lock[n].released
Closed(y) == closings[y] % 2 = 1
Bool(b) == IF b THEN 1 ELSE 0

Init == /\ item = [i \in Items |-> None] /\ lock = [n \in Names |-> None]
        /\ hist = [t \in Txs |-> <<>>]   /\ dead = [t \in Txs |-> FALSE]
        /\ closings = [y \in Years |-> 0] /\ sums = [y \in Years |-> 0]
        /\ refs = [i \in Items |-> 0]

Held(i) == [holder |-> i, released |-> FALSE]
Release(l, n) == [l EXCEPT ![n] = IF @ = None THEN None ELSE [@ EXCEPT !.released = TRUE]]
\* own.rs UNCHANGED_AND_UNUSED: #name = :name AND deleted = :false AND refs = :zero
Unused(i, old) == Live(i) /\ (CheckName => item[i].name = old) /\ (CheckRefs => refs[i] = 0)

Add(i, n) == /\ item[i] = None /\ LockFree(n)
             /\ item' = [item EXCEPT ![i] = [name |-> n, deleted |-> FALSE]]
             /\ lock' = [lock EXCEPT ![n] = Held(i)]
             /\ UNCHANGED <<hist, dead, closings, sums, refs>>
Rename(i, old, new) == /\ old # new /\ Unused(i, old) /\ LockFree(new)
             /\ item' = [item EXCEPT ![i].name = new]
             /\ lock' = Release([lock EXCEPT ![new] = Held(i)], old)
             /\ UNCHANGED <<hist, dead, closings, sums, refs>>
Delete(i, old) == /\ Unused(i, old)
             /\ item' = [item EXCEPT ![i].deleted = TRUE]
             /\ lock' = Release(lock, old)
             /\ UNCHANGED <<hist, dead, closings, sums, refs>>
\* Close or reopen, conditioned on the number of closing records read.
Toggle(y) == /\ closings[y] < MaxClosings
             /\ closings' = [closings EXCEPT ![y] = @ + 1]
             /\ UNCHANGED <<item, lock, hist, dead, sums, refs>>

\* One TransactWriteItems based on revision `base` (0 creates), which read
\* every year at some earlier, open count of closing records.
Write(t, base, next, del) ==
  LET prev  == IF base = 0 THEN None ELSE hist[t][base]
      new   == IF del THEN prev ELSE next
      years == {new.year} \cup (IF base = 0 THEN {} ELSE {prev.year})
      was   == IF base = 0 THEN {} ELSE prev.uses
      will  == IF del THEN {} ELSE next.uses
  IN /\ Len(hist[t]) < MaxRev
     /\ (del => base > 0)
     /\ IF CheckBase THEN base = Len(hist[t]) ELSE base <= Len(hist[t])
     /\ (base = 0 => Len(hist[t]) = 0)
     /\ (base > 0 => ~(dead[t] /\ base = Len(hist[t])))   \* usecase: read is live
     /\ \A y \in years : \E read \in 0..closings[y] : read % 2 = 0 /\ (CheckYear => read = closings[y])
     /\ \A i \in (will \ was) \cup (was \ will) : Live(i)
     /\ hist' = [hist EXCEPT ![t] = Append(@, new)]
     /\ dead' = [dead EXCEPT ![t] = del]
     /\ refs' = [i \in Items |-> refs[i] + Bool(i \in will \ was) - Bool(i \in was \ will)]
     /\ sums' = [y \in Years |-> sums[y] + Bool(~del /\ new.year = y) - Bool(base > 0 /\ prev.year = y)]
     /\ UNCHANGED <<item, lock, closings>>

Next == \/ \E i \in Items, n \in Names : Add(i, n) \/ Delete(i, n)
        \/ \E i \in Items, n, m \in Names : Rename(i, n, m)
        \/ \E y \in Years : Toggle(y)
        \/ \E t \in Txs, b \in 0..MaxRev, c \in Content : Write(t, b, c, FALSE)
        \/ \E t \in Txs, b \in 1..MaxRev : b <= Len(hist[t]) /\ Write(t, b, hist[t][b], TRUE)
Constr == TRUE
Spec == Init /\ [][Next]_vars

LiveTx(t) == Len(hist[t]) > 0 /\ ~dead[t]
Cur(t) == hist[t][Len(hist[t])]
UniqueNames == \A i, j \in Items : i # j /\ Live(i) /\ Live(j) => item[i].name # item[j].name
LocksHeld == \A i \in Items : Live(i) => lock[item[i].name] = Held(i)
RefsExact == \A i \in Items : refs[i] = Cardinality({t \in Txs : LiveTx(t) /\ i \in Cur(t).uses})
NoDangling == \A t \in Txs : LiveTx(t) => \A i \in Cur(t).uses : Live(i)
SumsExact == \A y \in Years : sums[y] = Cardinality({t \in Txs : LiveTx(t) /\ Cur(t).year = y})
Frozen == [][\A y \in Years : Closed(y) => sums'[y] = sums[y] /\
             \A t \in Txs : hist'[t] # hist[t] => Cur(t)'.year # y /\ (Len(hist[t]) > 0 => Cur(t).year # y)]_vars
AppendOnly == [][\A t \in Txs : SubSeq(hist'[t], 1, Len(hist[t])) = hist[t]]_vars
Sym == Permutations(Items) \cup Permutations(Names) \cup Permutations(Txs) \cup Permutations(Years)
=============================================================================
