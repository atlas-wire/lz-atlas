---- MODULE Timeout ----
EXTENDS Naturals
CONSTANT UnsafeAdmission
VARIABLES live, timer, wallElapsed, deadline, resting, exposed
vars == <<live, timer, wallElapsed, deadline, resting, exposed>>
Init == /\ live = TRUE /\ timer = 0 /\ wallElapsed = 0 /\ deadline = 0 /\ resting = FALSE /\ exposed = FALSE
Heartbeat == /\ live /\ timer' = 2 /\ wallElapsed' = 0 /\ deadline' = 2
             /\ UNCHANGED <<live, resting, exposed>>
EffectiveTimer ==
  IF UnsafeAdmission THEN timer
  ELSE IF deadline > wallElapsed THEN deadline - wallElapsed ELSE 0
Place == /\ live /\ (EffectiveTimer > 0 \/ UnsafeAdmission)
         /\ resting' = TRUE
         /\ exposed' = (exposed \/ timer = 0)
         /\ UNCHANGED <<live, timer, wallElapsed, deadline>>
Crash == /\ live /\ live' = FALSE /\ UNCHANGED <<timer, wallElapsed, deadline, resting, exposed>>
Sleep == /\ wallElapsed < 2 /\ wallElapsed' = 2 /\ timer' = 0 /\ resting' = FALSE
         /\ UNCHANGED <<live, deadline, exposed>>
Tick == /\ timer > 0 /\ timer' = timer - 1
        /\ wallElapsed' = IF wallElapsed < 2 THEN wallElapsed + 1 ELSE wallElapsed
        /\ resting' = IF timer = 1 THEN FALSE ELSE resting
        /\ UNCHANGED <<exposed, live, deadline>>
Next == Heartbeat \/ Place \/ Crash \/ Sleep \/ Tick
Spec == Init /\ [][Next]_vars
Protected == ~exposed /\ (resting => timer > 0)
====
