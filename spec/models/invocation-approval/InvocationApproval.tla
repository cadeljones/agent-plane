---- MODULE InvocationApproval ----
EXTENDS Naturals

CONSTANTS MaxInvocations, MaxRequests

VARIABLES session, host, harness, shown, request, sent, filed
vars == <<session, host, harness, shown, request, sent, filed>>

Waiting == {"running", "needs input", "needs approval"}

TypeOK ==
    /\ session \in {"active", "ended"}
    /\ host \in {"up", "lost", "replaced"}
    /\ harness \in {"idle", "working", "waiting for input", "waiting for approval"}
    /\ shown \in {"none", "running", "needs input", "needs approval", "finished", "failed"}
    /\ request \in {"none", "pending", "approved", "rejected"}
    /\ sent \in 0..MaxInvocations
    /\ filed \in 0..MaxRequests

Init ==
    /\ session = "active"
    /\ host = "up"
    /\ harness = "idle"
    /\ shown = "none"
    /\ request = "none"
    /\ sent = 0
    /\ filed = 0

Harnessing == session = "active" /\ host \in {"up", "replaced"}

ClientSendsInvocation ==
    /\ Harnessing
    /\ harness = "idle"
    /\ sent < MaxInvocations
    /\ harness' = "working"
    /\ shown' = "running"
    /\ sent' = sent + 1
    /\ UNCHANGED <<session, host, request, filed>>

HarnessFinishes ==
    /\ Harnessing
    /\ harness = "working"
    /\ harness' = "idle"
    /\ shown' = "finished"
    /\ UNCHANGED <<session, host, request, sent, filed>>

HarnessFails ==
    /\ Harnessing
    /\ harness = "working"
    /\ harness' = "idle"
    /\ shown' = "failed"
    /\ UNCHANGED <<session, host, request, sent, filed>>

HarnessAsksForInput ==
    /\ Harnessing
    /\ harness = "working"
    /\ harness' = "waiting for input"
    /\ shown' = "needs input"
    /\ UNCHANGED <<session, host, request, sent, filed>>

ClientAnswers ==
    /\ Harnessing
    /\ harness = "waiting for input"
    /\ harness' = "working"
    /\ shown' = "running"
    /\ UNCHANGED <<session, host, request, sent, filed>>

FileRequest ==
    /\ Harnessing
    /\ harness = "working"
    /\ request # "pending"
    /\ filed < MaxRequests
    /\ request' = "pending"
    /\ filed' = filed + 1
    /\ shown' = "needs approval"
    /\ UNCHANGED <<session, host, sent>>

SessionFilesRequestAndWaits ==
    /\ FileRequest
    /\ harness' = "waiting for approval"

SessionFilesRequestAndKeepsWorking ==
    /\ FileRequest
    /\ harness' = harness

Decide(outcome) ==
    /\ request = "pending"
    /\ request' = outcome
    /\ shown' = IF session = "active" THEN "running" ELSE shown
    /\ harness' = IF harness = "waiting for approval" /\ Harnessing THEN "working" ELSE harness
    /\ UNCHANGED <<session, host, sent, filed>>

PersonApproves == Decide("approved")

PersonRejects == Decide("rejected")

RequestExpires ==
    /\ request = "pending"
    /\ request' = "rejected"
    /\ shown' = IF session = "active" THEN "running" ELSE shown
    /\ harness' = IF harness = "waiting for approval" /\ Harnessing THEN "working" ELSE harness
    /\ UNCHANGED <<session, host, sent, filed>>

HarnessIsLost ==
    /\ session = "active"
    /\ host = "up"
    /\ host' = "lost"
    /\ UNCHANGED <<session, harness, shown, request, sent, filed>>

NewHarnessResumes ==
    /\ session = "active"
    /\ host = "lost"
    /\ host' = "replaced"
    /\ harness' \in {"idle", harness}
    /\ UNCHANGED <<session, shown, request, sent, filed>>

SessionEnds ==
    /\ session = "active"
    /\ session' = "ended"
    /\ harness' = "idle"
    /\ UNCHANGED <<host, shown, request, sent, filed>>

Done ==
    /\ session = "ended"
    /\ UNCHANGED vars

System ==
    \/ HarnessFinishes
    \/ HarnessFails
    \/ HarnessAsksForInput
    \/ SessionFilesRequestAndWaits
    \/ SessionFilesRequestAndKeepsWorking
    \/ RequestExpires
    \/ NewHarnessResumes

Next ==
    \/ ClientSendsInvocation
    \/ HarnessFinishes
    \/ HarnessFails
    \/ HarnessAsksForInput
    \/ ClientAnswers
    \/ SessionFilesRequestAndWaits
    \/ SessionFilesRequestAndKeepsWorking
    \/ PersonApproves
    \/ PersonRejects
    \/ RequestExpires
    \/ HarnessIsLost
    \/ NewHarnessResumes
    \/ SessionEnds
    \/ Done

Spec == Init /\ [][Next]_vars

FairSpec == Spec /\ WF_vars(RequestExpires)

Settled == ~ENABLED System

Expected(h) ==
    CASE h = "waiting for input" -> "needs input"
      [] h = "waiting for approval" -> "needs approval"
      [] OTHER -> "running"

ShownStateMatchesHarness ==
    (Settled /\ Harnessing /\ harness # "idle") => shown = Expected(harness)

NothingShownWaitingWhenNothingRuns ==
    (Settled /\ Harnessing /\ harness = "idle") => shown \notin Waiting

WaitingForApprovalShowsNeedsApproval ==
    (Harnessing /\ harness = "waiting for approval") => shown = "needs approval"

EndedSessionClosesInvocations ==
    session = "ended" => shown \notin Waiting

EndedSessionWithdrawsRequests ==
    session = "ended" => request # "pending"

UndecidedRequestExpires ==
    request = "pending" ~> request # "pending"

====
