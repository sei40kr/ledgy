---------------------------- MODULE ResentWrites ----------------------------
EXTENDS Integers, Sequences

CONSTANTS
  Requests,
  MaxAttempts

VARIABLES
  closingRecords,
  appliedTokens,
  countRead,
  attempts,
  inFlight,
  answer

vars == <<closingRecords, appliedTokens, countRead, attempts, inFlight, answer>>

Init ==
  /\ closingRecords = <<>>
  /\ appliedTokens = {}
  /\ countRead = [r \in Requests |-> 0]
  /\ attempts = [r \in Requests |-> 0]
  /\ inFlight = [r \in Requests |-> 0]
  /\ answer = [r \in Requests |-> "none"]

ReadAndSend(r) ==
  /\ attempts[r] = 0
  /\ countRead' = [countRead EXCEPT ![r] = Len(closingRecords)]
  /\ attempts' = [attempts EXCEPT ![r] = 1]
  /\ inFlight' = [inFlight EXCEPT ![r] = 1]
  /\ UNCHANGED <<closingRecords, appliedTokens, answer>>

Resend(r) ==
  /\ answer[r] = "none"
  /\ attempts[r] \in 1..(MaxAttempts - 1)
  /\ attempts' = [attempts EXCEPT ![r] = @ + 1]
  /\ inFlight' = [inFlight EXCEPT ![r] = @ + 1]
  /\ UNCHANGED <<closingRecords, appliedTokens, countRead, answer>>

AnswerOrLoseResponse(r, response) ==
  answer' \in {answer} \cup
    (IF answer[r] = "none" THEN {[answer EXCEPT ![r] = response]} ELSE {})

TokenKnown(r) == r \in appliedTokens
UnchangedSinceRead(r) == Len(closingRecords) = countRead[r]

Receive(r) ==
  /\ inFlight[r] > 0
  /\ inFlight' = [inFlight EXCEPT ![r] = @ - 1]
  /\ IF TokenKnown(r) THEN
       /\ AnswerOrLoseResponse(r, "applied")
       /\ UNCHANGED <<closingRecords, appliedTokens>>
     ELSE IF UnchangedSinceRead(r) THEN
       /\ closingRecords' = Append(SubSeq(closingRecords, 1, countRead[r]), r)
       /\ appliedTokens' = appliedTokens \cup {r}
       /\ AnswerOrLoseResponse(r, "applied")
     ELSE
       /\ AnswerOrLoseResponse(r, "refused")
       /\ UNCHANGED <<closingRecords, appliedTokens>>
  /\ UNCHANGED <<countRead, attempts>>

Next == \E r \in Requests : ReadAndSend(r) \/ Resend(r) \/ Receive(r)

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
Recorded(r) == \E i \in DOMAIN closingRecords : closingRecords[i] = r

RefusedIsNeverApplied ==
  \A r \in Requests : []((answer[r] = "refused") => []~Recorded(r))

AppliedIsNeverOverwritten ==
  \A r \in Requests : [](Recorded(r) => []Recorded(r))
=============================================================================
