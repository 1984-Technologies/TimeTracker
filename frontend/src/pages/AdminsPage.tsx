import { useState, type FormEvent } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { changePassword, createAdmin, currentAdmin, getAdmins, logout } from "../api";
import { ErrorState } from "../components/Feedback";
import { ShieldCheck } from "lucide-react";

export function AdminsPage() {
  const cache = useQueryClient();
  const admins = useQuery({ queryKey: ["admins"], queryFn: ({ signal }) => getAdmins(signal) });
  const me = useQuery({ queryKey: ["me"], queryFn: ({ signal }) => currentAdmin(signal) });
  const [message, setMessage] = useState("");
  const [messageIsError, setMessageIsError] = useState(false);
  const [busy, setBusy] = useState(false);
  async function submit(event: FormEvent<HTMLFormElement>, id?: string) {
    event.preventDefault(); const form = event.currentTarget; const values = new FormData(form); setBusy(true); setMessage(""); setMessageIsError(false);
    try {
      if (id) { await changePassword(id, String(values.get("password"))); if (id === me.data?.id) { await logout(); return; } }
      else await createAdmin(String(values.get("username")), String(values.get("password")));
      form.reset(); await cache.invalidateQueries({ queryKey: ["admins"] }); setMessage(id ? "Password changed." : "Administrator created.");
    } catch (error) { setMessageIsError(true); setMessage((error as Error).message); }
    finally { setBusy(false); }
  }
  return <section className="space-y-6">
    <h1 className="text-3xl font-semibold tracking-[-0.04em] sm:text-4xl">Administrators</h1>
    <form className="space-y-4 border-t border-black/10 px-4 pt-5 sm:px-6" onSubmit={(event) => void submit(event)}><div className="flex items-center gap-3"><span className="grid size-10 place-items-center rounded-xl bg-accent/10 text-accent"><ShieldCheck className="size-5" aria-hidden="true" /></span><h2 className="font-semibold tracking-tight">Create administrator</h2></div>
      <label className="block">Username<input className="auth-input" name="username" required maxLength={200} autoComplete="off" /></label>
      <label className="block">Password<input className="auth-input" type="password" name="password" required maxLength={1024} autoComplete="new-password" /></label>
      <button className="auth-button" disabled={busy}>Create administrator</button>
    </form>
    {message && <p role="status" className={messageIsError ? "text-[#b42318]" : undefined}>{message}</p>}
    {admins.isPending ? <p>Loading administrators…</p> : admins.isError ? <ErrorState error={admins.error} /> : admins.data.map((admin) => <form key={admin.id} className="flex flex-wrap items-end gap-3 border-t border-black/10 px-4 pt-5 sm:px-6" onSubmit={(event) => void submit(event, admin.id)}>
      <label className="grow">New password for {admin.username}<input className="auth-input" name="password" type="password" required maxLength={1024} autoComplete="new-password" /></label><button className="auth-secondary" disabled={busy}>Change password</button>
    </form>)}
  </section>;
}
