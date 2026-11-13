---- MODULE SessionRuntime ----
EXTENDS Naturals, FiniteSets

CONSTANTS MaxIdentities, MaxInvocations

Ids == 1..MaxIdentities
Live == {"open", "closing"}
IdState == {"unopened", "open", "closing", "closed"}

VARIABLES placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur,
          request, invocation, finished, saved, approved, revoked
vars == <<placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur,
          request, invocation, finished, saved, approved, revoked>>

TypeOK ==
    /\ placement \in {"hosted", "client"}
    /\ session \in {"launching", "active", "ending", "ended", "failed"}
    /\ sandbox \in {"none", "placing", "running", "lost", "replacing", "failed", "released"}
    /\ harness \in {"none", "placing", "running", "lost", "replacing", "failed", "disconnected", "released"}
    /\ sid \in [Ids -> IdState]
    /\ sgrants \in [Ids -> SUBSET {"template", "approved"}]
    /\ scur \in 0..MaxIdentities
    /\ bid \in [Ids -> IdState]
    /\ bcur \in 0..MaxIdentities
    /\ request \in 0..MaxIdentities
    /\ invocation \in {"idle", "running"}
    /\ finished \in 0..MaxInvocations
    /\ saved \in 0..MaxInvocations
    /\ approved \in BOOLEAN
    /\ revoked \in BOOLEAN

Init ==
    /\ placement \in {"hosted", "client"}
    /\ session = "launching"
    /\ sandbox = "none"
    /\ harness = "none"
    /\ sid = [i \in Ids |-> "unopened"]
    /\ sgrants = [i \in Ids |-> {}]
    /\ scur = 0
    /\ bid = [i \in Ids |-> "unopened"]
    /\ bcur = 0
    /\ request = 0
    /\ invocation = "idle"
    /\ finished = 0
    /\ saved = 0
    /\ approved = FALSE
    /\ revoked = FALSE

Opened(ids, cur) == cur # 0 /\ ids[cur] = "open"

Close(ids, cur) == IF Opened(ids, cur) THEN [ids EXCEPT ![cur] = "closing"] ELSE ids

CloseBoth ==
    /\ sid' = Close(sid, scur)
    /\ bid' = Close(bid, bcur)

DispatcherOpensIdentities ==
    /\ session = "launching"
    /\ ~revoked
    /\ scur = 0
    /\ sid' = [sid EXCEPT ![1] = "open"]
    /\ sgrants' = [sgrants EXCEPT ![1] = {"template"}]
    /\ scur' = 1
    /\ bid' = [bid EXCEPT ![1] = "open"]
    /\ bcur' = 1
    /\ UNCHANGED <<placement, session, sandbox, harness, request, invocation, finished, saved, approved, revoked>>

ProvisionerPlacesSandbox ==
    /\ \/ session = "launching" /\ sandbox = "none"
       \/ session = "active" /\ sandbox \in {"replacing", "released"}
    /\ Opened(bid, bcur)
    /\ sandbox' = "placing"
    /\ UNCHANGED <<placement, session, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

SandboxStarts ==
    /\ sandbox = "placing"
    /\ sandbox' = "running"
    /\ UNCHANGED <<placement, session, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

SandboxLaunchFails ==
    /\ sandbox = "placing"
    /\ sandbox' = "failed"
    /\ UNCHANGED <<placement, session, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

ProvisionerReleasesFailedSandbox ==
    /\ sandbox = "failed"
    /\ sandbox' = "released"
    /\ UNCHANGED <<placement, session, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

ProvisionerPlacesHarness ==
    /\ placement = "hosted"
    /\ \/ session = "launching" /\ harness = "none" /\ sandbox = "running"
       \/ session = "active" /\ harness \in {"replacing", "released"}
    /\ Opened(sid, scur)
    /\ harness' = "placing"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

HarnessStarts ==
    /\ harness = "placing"
    /\ harness' = "running"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

HarnessLaunchFails ==
    /\ harness = "placing"
    /\ harness' = "failed"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

ProvisionerReleasesFailedHarness ==
    /\ harness = "failed"
    /\ harness' = "released"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

ClientStartsHarness ==
    /\ placement = "client"
    /\ session = "launching"
    /\ harness = "none"
    /\ sandbox = "running"
    /\ Opened(sid, scur)
    /\ harness' = "running"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

SessionBecomesActive ==
    /\ session = "launching"
    /\ sandbox = "running"
    /\ harness = "running"
    /\ session' = "active"
    /\ UNCHANGED <<placement, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

DispatcherClosesFailedLaunch ==
    /\ session \in {"launching", "active"}
    /\ \/ sandbox \in {"failed", "released"}
       \/ harness \in {"failed", "released"}
    /\ CloseBoth
    /\ session' = "failed"
    /\ UNCHANGED <<placement, sandbox, harness, sgrants, scur, bcur, request, invocation, finished, saved, approved, revoked>>

SandboxIsLost ==
    /\ session = "active"
    /\ sandbox = "running"
    /\ bcur < MaxIdentities
    /\ sandbox' = "lost"
    /\ UNCHANGED <<placement, session, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

DispatcherClosesLostSandboxIdentity ==
    /\ session = "active"
    /\ sandbox = "lost"
    /\ bid' = Close(bid, bcur)
    /\ sandbox' = "replacing"
    /\ UNCHANGED <<placement, session, harness, sid, sgrants, scur, bcur, request, invocation, finished, saved, approved, revoked>>

DispatcherOpensReplacementSandboxIdentity ==
    /\ session = "active"
    /\ sandbox = "replacing"
    /\ ~revoked
    /\ bid[bcur] = "closed"
    /\ bcur < MaxIdentities
    /\ bid' = [bid EXCEPT ![bcur + 1] = "open"]
    /\ bcur' = bcur + 1
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, request, invocation, finished, saved, approved, revoked>>

HarnessIsLost ==
    /\ placement = "hosted"
    /\ session = "active"
    /\ harness = "running"
    /\ scur < MaxIdentities
    /\ harness' = "lost"
    /\ invocation' = "idle"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, finished, saved, approved, revoked>>

DispatcherClosesLostHarnessIdentity ==
    /\ session = "active"
    /\ harness = "lost"
    /\ sid' = Close(sid, scur)
    /\ harness' = "replacing"
    /\ UNCHANGED <<placement, session, sandbox, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

DispatcherOpensReplacementSessionIdentity ==
    /\ session = "active"
    /\ harness = "replacing"
    /\ ~revoked
    /\ sid[scur] = "closed"
    /\ scur < MaxIdentities
    /\ sid' = [sid EXCEPT ![scur + 1] = "open"]
    /\ sgrants' = [sgrants EXCEPT ![scur + 1] = sgrants[scur]]
    /\ scur' = scur + 1
    /\ UNCHANGED <<placement, session, sandbox, harness, bid, bcur, request, invocation, finished, saved, approved, revoked>>

ClientHarnessDisconnects ==
    /\ placement = "client"
    /\ session = "active"
    /\ harness = "running"
    /\ harness' = "disconnected"
    /\ invocation' = "idle"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, finished, saved, approved, revoked>>

ClientHarnessReconnects ==
    /\ session = "active"
    /\ harness = "disconnected"
    /\ harness' = "running"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

DispatcherEndsUnconnectedSession ==
    /\ placement = "client"
    /\ \/ session = "launching" /\ harness = "none" /\ sandbox = "running"
       \/ session = "active" /\ harness = "disconnected"
    /\ session' = "ending"
    /\ UNCHANGED <<placement, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

OperatorRevoked ==
    /\ ~revoked
    /\ revoked' = TRUE
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved>>

DispatcherRefusesRevokedLaunch ==
    /\ revoked
    /\ session = "launching"
    /\ scur = 0
    /\ session' = "failed"
    /\ UNCHANGED <<placement, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

DispatcherEndsRevokedSession ==
    /\ revoked
    /\ session \in {"launching", "active"}
    /\ scur # 0
    /\ session' = "ending"
    /\ UNCHANGED <<placement, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

BrokerEndsClosingIdentity ==
    \/ /\ \E i \in Ids :
            /\ sid[i] = "closing"
            /\ sid' = [sid EXCEPT ![i] = "closed"]
       /\ UNCHANGED <<placement, session, sandbox, harness, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>
    \/ /\ \E i \in Ids :
            /\ bid[i] = "closing"
            /\ bid' = [bid EXCEPT ![i] = "closed"]
       /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, bcur, request, invocation, finished, saved, approved, revoked>>

ClientSendsInvocation ==
    /\ session = "active"
    /\ harness = "running"
    /\ invocation = "idle"
    /\ finished < MaxInvocations
    /\ invocation' = "running"
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur, request, finished, saved, approved, revoked>>

InvocationFinishes ==
    /\ harness = "running"
    /\ invocation = "running"
    /\ invocation' = "idle"
    /\ finished' = finished + 1
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur, request, saved, approved, revoked>>

TranscriptSaved ==
    /\ harness = "running"
    /\ saved < finished
    /\ saved' = finished
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, approved, revoked>>

SessionFilesAccessRequest ==
    /\ session = "active"
    /\ harness = "running"
    /\ request = 0
    /\ ~approved
    /\ Opened(sid, scur)
    /\ request' = scur
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur, invocation, finished, saved, approved, revoked>>

PersonApproves ==
    /\ request # 0
    /\ sgrants' = [sgrants EXCEPT ![request] = @ \cup {"approved"}]
    /\ approved' = TRUE
    /\ request' = 0
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, scur, bid, bcur, invocation, finished, saved, revoked>>

PersonRejects ==
    /\ request # 0
    /\ request' = 0
    /\ UNCHANGED <<placement, session, sandbox, harness, sid, sgrants, scur, bid, bcur, invocation, finished, saved, approved, revoked>>

SessionEnds ==
    /\ session = "active"
    /\ session' = "ending"
    /\ UNCHANGED <<placement, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

DispatcherClosesEndedSessionsIdentities ==
    /\ session = "ending"
    /\ Opened(sid, scur) \/ Opened(bid, bcur)
    /\ CloseBoth
    /\ UNCHANGED <<placement, session, sandbox, harness, sgrants, scur, bcur, request, invocation, finished, saved, approved, revoked>>

ProvisionerReleasesSandbox ==
    /\ session \in {"ending", "failed"}
    /\ sandbox \in {"running", "lost", "replacing", "failed"}
    /\ sandbox' = "released"
    /\ UNCHANGED <<placement, session, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

ReleaseHarness ==
    /\ session \in {"ending", "failed"}
    /\ harness \in {"running", "lost", "replacing", "failed", "disconnected"}
    /\ harness = "running" => saved = finished
    /\ harness' = "released"
    /\ invocation' = "idle"
    /\ UNCHANGED <<placement, session, sandbox, sid, sgrants, scur, bid, bcur, request, finished, saved, approved, revoked>>

SessionEnded ==
    /\ session = "ending"
    /\ sandbox \in {"none", "released"}
    /\ harness \in {"none", "released"}
    /\ ~Opened(sid, scur)
    /\ ~Opened(bid, bcur)
    /\ session' = "ended"
    /\ UNCHANGED <<placement, sandbox, harness, sid, sgrants, scur, bid, bcur, request, invocation, finished, saved, approved, revoked>>

Done ==
    /\ session \in {"ended", "failed"}
    /\ UNCHANGED vars

System ==
    \/ DispatcherOpensIdentities
    \/ ProvisionerPlacesSandbox
    \/ SandboxStarts
    \/ ProvisionerReleasesFailedSandbox
    \/ ProvisionerPlacesHarness
    \/ HarnessStarts
    \/ ProvisionerReleasesFailedHarness
    \/ SessionBecomesActive
    \/ DispatcherClosesFailedLaunch
    \/ DispatcherClosesLostSandboxIdentity
    \/ DispatcherOpensReplacementSandboxIdentity
    \/ DispatcherClosesLostHarnessIdentity
    \/ DispatcherOpensReplacementSessionIdentity
    \/ DispatcherEndsUnconnectedSession
    \/ DispatcherRefusesRevokedLaunch
    \/ DispatcherEndsRevokedSession
    \/ BrokerEndsClosingIdentity
    \/ InvocationFinishes
    \/ TranscriptSaved
    \/ DispatcherClosesEndedSessionsIdentities
    \/ ProvisionerReleasesSandbox
    \/ ReleaseHarness
    \/ SessionEnded

Next ==
    \/ System
    \/ SandboxLaunchFails
    \/ HarnessLaunchFails
    \/ ClientStartsHarness
    \/ SandboxIsLost
    \/ HarnessIsLost
    \/ ClientHarnessDisconnects
    \/ ClientHarnessReconnects
    \/ OperatorRevoked
    \/ ClientSendsInvocation
    \/ SessionFilesAccessRequest
    \/ PersonApproves
    \/ PersonRejects
    \/ SessionEnds
    \/ Done

Spec == Init /\ [][Next]_vars

Fairness ==
    /\ WF_vars(DispatcherOpensIdentities)
    /\ WF_vars(ProvisionerPlacesSandbox)
    /\ WF_vars(SandboxStarts)
    /\ WF_vars(ProvisionerReleasesFailedSandbox)
    /\ WF_vars(ProvisionerPlacesHarness)
    /\ WF_vars(HarnessStarts)
    /\ WF_vars(ProvisionerReleasesFailedHarness)
    /\ WF_vars(SessionBecomesActive)
    /\ WF_vars(DispatcherClosesFailedLaunch)
    /\ WF_vars(DispatcherClosesLostSandboxIdentity)
    /\ WF_vars(DispatcherOpensReplacementSandboxIdentity)
    /\ WF_vars(DispatcherClosesLostHarnessIdentity)
    /\ WF_vars(DispatcherOpensReplacementSessionIdentity)
    /\ WF_vars(DispatcherEndsUnconnectedSession)
    /\ WF_vars(DispatcherRefusesRevokedLaunch)
    /\ WF_vars(DispatcherEndsRevokedSession)
    /\ WF_vars(BrokerEndsClosingIdentity)
    /\ WF_vars(InvocationFinishes)
    /\ WF_vars(TranscriptSaved)
    /\ WF_vars(DispatcherClosesEndedSessionsIdentities)
    /\ WF_vars(ProvisionerReleasesSandbox)
    /\ WF_vars(ReleaseHarness)
    /\ WF_vars(SessionEnded)

FairSpec == Spec /\ Fairness

Settled == ~ENABLED System

LiveSessionIds == {i \in Ids : sid[i] \in Live /\ sgrants[i] # {}}

LiveSandboxIds == {i \in Ids : bid[i] \in Live}

NoAccess == LiveSessionIds = {} /\ LiveSandboxIds = {}

AccessEndsWithSession ==
    session \in {"ended", "failed"} ~> NoAccess

OneIdentityAtATime ==
    Cardinality(LiveSessionIds) <= 1 /\ Cardinality(LiveSandboxIds) <= 1

ApprovedGrantsFollowSession ==
    (approved /\ session = "active" /\ harness = "running") => "approved" \in sgrants[scur]

FinishedWorkSurvivesHarnessLoss ==
    harness \in {"lost", "disconnected"} => saved = finished

RunningPartsHaveIdentities ==
    (session = "active" /\ ~revoked) =>
        /\ harness = "running" => Opened(sid, scur)
        /\ sandbox = "running" => Opened(bid, bcur)

SandboxLossKeepsInvocation ==
    [][(sandbox = "running" /\ sandbox' = "lost") => invocation' = invocation]_vars

RevocationEndsAccess ==
    revoked ~> NoAccess

NoIdentityOpensAfterRevocation ==
    [][revoked => (scur' = scur /\ bcur' = bcur)]_vars

EndedSessionCleansUp ==
    (Settled /\ session \in {"ended", "failed"}) =>
        /\ sandbox \in {"none", "released"}
        /\ harness \in {"none", "released"}
        /\ \A i \in Ids : sid[i] \notin Live /\ bid[i] \notin Live

NoSessionStuck ==
    Settled =>
        \/ session \in {"ended", "failed"}
        \/ session = "active" /\ sandbox = "running" /\ harness = "running"

====
