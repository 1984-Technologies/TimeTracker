export interface SessionInfo { expires_in: number }
type SessionStatus = "checking" | "signedOut" | "signedIn";
let status: SessionStatus = "checking";
let timer: ReturnType<typeof setTimeout> | undefined;
let requests = new AbortController();
const listeners = new Set<() => void>();

export const getSessionStatus = () => status;
export const sessionSignal = () => requests.signal;
export function subscribeSession(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
export function clearSession() {
  status = "signedOut";
  clearTimeout(timer);
  requests.abort();
  requests = new AbortController();
  for (const listener of listeners) listener();
}
export function setSession(response: SessionInfo) {
  if (!Number.isFinite(response.expires_in) || response.expires_in <= 0 || response.expires_in > 900) {
    throw new Error("Invalid dashboard session");
  }
  clearTimeout(timer);
  status = "signedIn";
  timer = setTimeout(clearSession, response.expires_in * 1000);
  for (const listener of listeners) listener();
}
