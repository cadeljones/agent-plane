const sessions = {
  launching: "Starting",
  active: "Running",
  ending: "Ending",
  ended: "Ended",
  failed: "Launch failed",
};

const parts = {
  none: "none",
  placing: "being placed",
  running: "running",
  lost: "lost",
  replacing: "being replaced",
  failed: "failed to start",
  disconnected: "disconnected",
  released: "released",
};

const live = (ids, grants) =>
  Object.keys(ids).filter((i) => ["open", "closing"].includes(ids[i]) && (!grants || grants[i].length > 0));

const access = (v) => {
  const session = live(v.sid, v.sgrants);
  const sandbox = live(v.bid);
  if (session.length > 1 || sandbox.length > 1) return "two identities can act";
  if (session.length === 0 && sandbox.length === 0) return "no access";
  const grants = session.length && v.sgrants[session[0]].includes("approved") ? "approved grants" : "";
  return ["access", grants].filter((part) => part !== "").join(" with ");
};

const transcript = (v) => (v.saved < v.finished ? "finished work not saved" : "");

export const title = "Session runtime";

export const state = (v) =>
  [
    `${sessions[v.session]} (${v.placement === "hosted" ? "hosted" : "client-run"})`,
    `harness ${parts[v.harness]}`,
    `sandbox ${parts[v.sandbox]}`,
    access(v),
    v.revoked ? "operator revoked" : "",
    transcript(v),
  ]
    .filter((part) => part !== "")
    .join(", ");

const steps = {
  DispatcherOpensIdentities: "the dispatcher opens the session's and the sandbox's identities",
  ProvisionerPlacesSandbox: "the provisioner places a sandbox",
  SandboxStarts: "the sandbox starts",
  SandboxLaunchFails: "the sandbox fails to start",
  ProvisionerReleasesFailedSandbox: "the provisioner releases the failed sandbox",
  ProvisionerPlacesHarness: "the provisioner places the harness on a harness host",
  HarnessStarts: "the hosted harness starts",
  HarnessLaunchFails: "the hosted harness fails to start",
  ProvisionerReleasesFailedHarness: "the provisioner releases the failed harness",
  ClientStartsHarness: "the harness client starts the harness",
  SessionBecomesActive: "the session is running",
  DispatcherClosesFailedLaunch: "the dispatcher closes the identities of the failed launch",
  SandboxIsLost: "the sandbox is lost or restarts",
  DispatcherClosesLostSandboxIdentity: "the dispatcher closes the lost sandbox's identity",
  DispatcherOpensReplacementSandboxIdentity: "the dispatcher opens a new sandbox identity",
  HarnessIsLost: "the hosted harness is lost or restarts",
  DispatcherClosesLostHarnessIdentity: "the dispatcher closes the lost harness's identity",
  DispatcherOpensReplacementSessionIdentity: "the dispatcher opens a new session identity with the same grants",
  ClientHarnessDisconnects: "the harness client disconnects",
  ClientHarnessReconnects: "the harness client reconnects",
  DispatcherEndsUnconnectedSession: "the harness client stays away too long",
  OperatorRevoked: "the operator or client that started the session is revoked",
  DispatcherRefusesRevokedLaunch: "the dispatcher refuses to launch for a revoked operator",
  DispatcherEndsRevokedSession: "the dispatcher ends the revoked operator's session",
  BrokerEndsClosingIdentity: "the access broker ends a closing identity's access",
  ClientSendsInvocation: "a client sends an invocation",
  InvocationFinishes: "the invocation finishes",
  TranscriptSaved: "the transcript is saved outside the harness host",
  SessionFilesAccessRequest: "the session files an access request",
  PersonApproves: "a person approves the request",
  PersonRejects: "a person rejects the request",
  SessionEnds: "a client or the session ends it, or it idles too long",
  DispatcherClosesEndedSessionsIdentities: "the dispatcher closes the ended session's identities",
  ProvisionerReleasesSandbox: "the provisioner releases the sandbox",
  ReleaseHarness: "the hosted harness is released, or the harness client lets go",
  SessionEnded: "the session is ended",
  Done: "nothing more happens",
};

export const step = (action, from) =>
  action === "PersonApproves" && from.request !== from.scur
    ? "a person approves a request the old identity filed"
    : steps[action];
