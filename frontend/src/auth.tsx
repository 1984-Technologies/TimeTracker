import { useEffect, useState, useSyncExternalStore, type FormEvent, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Clock3 } from "lucide-react";
import { login, restoreSession } from "./api";
import { getSessionStatus, setSession, subscribeSession } from "./session";

export function AuthGate({ children }: { children: ReactNode }) {
  const status = useSyncExternalStore(subscribeSession, getSessionStatus);
  const cache = useQueryClient();
  const [problem, setProblem] = useState("");
  const [attempt, setAttempt] = useState(0);

  useEffect(() => subscribeSession(() => { void cache.cancelQueries(); cache.clear(); }), [cache]);
  useEffect(() => {
    if (status !== "checking") return;
    const controller = new AbortController();
    void restoreSession(controller.signal).then((response) => {
      if (!controller.signal.aborted) setSession(response);
    }).catch(() => {
      if (!controller.signal.aborted && getSessionStatus() === "checking") {
        setProblem("Could not check your session. Make sure the backend is running.");
      }
    });
    return () => controller.abort();
  }, [status, attempt]);

  if (status === "signedIn") return children;
  if (status === "signedOut") return <LoginPage />;
  return <main className="mx-auto max-w-md space-y-3 px-6 py-20">
    {problem ? <>
      <p role="alert">{problem}</p>
      <button type="button" className="auth-button" onClick={() => {
        setProblem("");
        setAttempt((value) => value + 1);
      }}>Retry</button>
    </> : <p role="status">Checking your session…</p>}
  </main>;
}
function LoginPage() {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    setBusy(true); setError("");
    try { setSession(await login(String(data.get("username")), String(data.get("password")))); }
    catch (error) { setError(String(error instanceof Error ? error.message : error)); }
    finally { setBusy(false); }
  }
  return <main className="mx-auto max-w-md px-6 py-20">
    <header className="mb-10 flex items-center gap-3 text-4xl font-semibold tracking-tight text-heading">
      <span className="grid size-11 shrink-0 place-items-center rounded-xl bg-heading text-white shadow-sm">
        <Clock3 className="size-5" aria-hidden="true" />
      </span>
      TimeTracker
    </header>
    <h1 className="mb-6 text-3xl font-semibold">Sign In</h1>
    <form onSubmit={submit} className="space-y-4">
      <label className="block">Username<input name="username" autoComplete="username" required maxLength={200} className="auth-input" /></label>
      <label className="block">Password<input name="password" type="password" autoComplete="current-password" required maxLength={1024} className="auth-input" /></label>
      <button disabled={busy} className="auth-button">{busy ? "Signing in…" : "Sign in"}</button>
      {error && <p role="alert" className="text-[#b42318]">{error}</p>}
    </form>
  </main>;
}
