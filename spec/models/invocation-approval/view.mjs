const open = ["running", "needs input", "needs approval"];

const active = (v) => {
  if (v.harness === "idle") return open.includes(v.shown) ? `Shows ${v.shown}, but no turn is running` : "No turn running";
  if (v.harness === "working") return v.shown === "running" ? "Running" : `Shows ${v.shown}, but the harness is working`;
  const wanted = v.harness === "waiting for input" ? "needs input" : "needs approval";
  return v.shown === wanted ? `Shows ${wanted}` : `Shows ${v.shown}, but the harness is ${v.harness}`;
};

const ended = (v) =>
  [
    "Session ended",
    open.includes(v.shown) ? "an invocation still open" : "",
    v.request === "pending" ? "a request still pending" : "",
  ]
    .filter((part) => part !== "")
    .join(", ");

export const title = "Invocation and approval";

export const state = (v) => {
  if (v.session === "ended") return ended(v);
  if (v.host === "lost") return "Harness lost";
  return active(v);
};

const steps = {
  ClientSendsInvocation: "a client sends an invocation",
  HarnessFinishes: "the harness finishes",
  HarnessFails: "the harness fails",
  HarnessAsksForInput: "the harness asks for input",
  ClientAnswers: "a client answers in the terminal",
  SessionFilesRequestAndWaits: "the session files an access request and waits",
  SessionFilesRequestAndKeepsWorking: "the session files an access request and keeps working",
  Decide: "a person decides the request",
  RequestExpires: "the request expires undecided and counts as rejected",
  HarnessIsLost: "the hosted harness is lost",
  NewHarnessResumes: "a new harness resumes from the transcript",
  SessionEnds: "a client or the session ends it, or it idles too long",
  Done: "nothing more happens",
};

const drawnFrom = {
  SessionEnds: ["No turn running", "Running", "Shows needs approval", "Shows needs approval, but the harness is working"],
  HarnessIsLost: ["Running", "Shows needs approval", "Shows needs input"],
};

export const step = (action, from, to) => {
  if (drawnFrom[action] && !drawnFrom[action].includes(state(from))) return null;
  if (action === "Decide") return `a person ${to.request === "approved" ? "approves" : "rejects"} the request`;
  if (action === "NewHarnessResumes" && to.harness === "idle" && from.harness !== "idle") {
    return "a new harness resumes without the in-flight turn";
  }
  return steps[action];
};
