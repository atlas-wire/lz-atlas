---- MODULE Journal ----
EXTENDS Naturals, FiniteSets
CONSTANT UnsafeRetry
VARIABLES journal, inFlight, applied, replied, status
vars == <<journal, inFlight, applied, replied, status>>
Init == /\ journal = 0 /\ inFlight = {} /\ applied = {} /\ replied = FALSE /\ status = "none"
Prepare == /\ journal = 0 /\ journal' = 1 /\ status' = "unresolved"
           /\ UNCHANGED <<inFlight, applied, replied>>
Send == /\ journal # 0 /\ status = "unresolved"
        /\ inFlight' = inFlight \cup {journal}
        /\ UNCHANGED <<journal, applied, replied, status>>
Apply == \E tx \in inFlight :
        /\ applied' = applied \cup {tx} /\ inFlight' = inFlight \ {tx}
        /\ UNCHANGED <<journal, replied, status>>
Nonce21 == /\ journal \in inFlight \cup applied /\ ~replied /\ status = "unresolved"
           /\ status' = IF UnsafeRetry THEN "refused" ELSE "unresolved"
           /\ UNCHANGED <<journal, inFlight, applied, replied>>
ReconcileReceipt == /\ journal \in applied /\ ~replied
                    /\ replied' = TRUE /\ status' = "applied"
                    /\ UNCHANGED <<journal, inFlight, applied>>
Reply == /\ journal \in applied /\ ~replied /\ replied' = TRUE /\ status' = "applied"
         /\ UNCHANGED <<journal, inFlight, applied>>
Restart == /\ ~replied /\ journal # 0
           /\ journal' = IF UnsafeRetry THEN 2 ELSE journal
           /\ status' = "unresolved"
           /\ UNCHANGED <<replied, inFlight, applied>>
Next == Prepare \/ Send \/ Apply \/ Nonce21 \/ ReconcileReceipt \/ Reply \/ Restart
Spec == Init /\ [][Next]_vars
SingleExecution == Cardinality(applied) <= 1 /\ (status = "refused" => applied = {})
====
