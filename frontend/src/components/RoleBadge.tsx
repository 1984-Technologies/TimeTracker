import { Plus } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { roleColor } from "../roles";

interface RoleBadgeProps {
  role: string | null | undefined;
  suggestions?: string[];
  editable?: boolean;
  onSave?: (role: string | null) => Promise<void>;
}

export function RoleBadge({ role, suggestions = [], editable = false, onSave }: RoleBadgeProps) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState(role ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listId = useId();
  const normalizedRole = role?.trim() || null;

  useEffect(() => {
    setDraft(normalizedRole ?? "");
  }, [normalizedRole]);

  useEffect(() => {
    if (!open) return;
    inputRef.current?.focus();
    function handleOutside(event: MouseEvent) {
      if (containerRef.current && !containerRef.current.contains(event.target as Node)) {
        setOpen(false);
        setError(null);
      }
    }
    function handleKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setOpen(false);
        setError(null);
      }
    }
    document.addEventListener("mousedown", handleOutside);
    document.addEventListener("keydown", handleKey);
    return () => {
      document.removeEventListener("mousedown", handleOutside);
      document.removeEventListener("keydown", handleKey);
    };
  }, [open]);

  async function commit(nextRole: string | null) {
    if (!onSave) return;
    setSaving(true);
    setError(null);
    try {
      await onSave(nextRole);
      setOpen(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save role");
    } finally {
      setSaving(false);
    }
  }

  function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    event.stopPropagation();
    const trimmed = draft.trim();
    void commit(trimmed.length > 0 ? trimmed : null);
  }

  if (!editable || !onSave) {
    if (!normalizedRole) return null;
    return (
      <span className="inline-flex items-center gap-1.5 rounded-full border border-slate-200 bg-white px-2.5 py-0.5 text-[11px] font-medium text-slate-700">
        <span
          className="size-1.5 shrink-0 rounded-full"
          style={{ backgroundColor: roleColor(normalizedRole) }}
          aria-hidden="true"
        />
        <span className="max-w-32 truncate">{normalizedRole}</span>
      </span>
    );
  }

  return (
    <div
      ref={containerRef}
      className="relative inline-flex"
      onClick={(event) => event.stopPropagation()}
    >
      <button
        type="button"
        onClick={(event) => {
          event.preventDefault();
          event.stopPropagation();
          setDraft(normalizedRole ?? "");
          setError(null);
          setOpen((current) => !current);
        }}
        title={normalizedRole ? `Role: ${normalizedRole} (click to edit)` : "Assign role"}
        className={
          normalizedRole
            ? "inline-flex items-center gap-1.5 rounded-full border border-slate-200 bg-white px-2.5 py-0.5 text-[11px] font-medium text-slate-700 transition hover:border-slate-300 hover:bg-slate-50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
            : "inline-flex items-center gap-1 rounded-full border border-dashed border-slate-300 px-2 py-0.5 text-[11px] font-medium text-slate-500 transition hover:border-accent hover:text-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
        }
      >
        {normalizedRole ? (
          <>
            <span
              className="size-1.5 shrink-0 rounded-full"
              style={{ backgroundColor: roleColor(normalizedRole) }}
              aria-hidden="true"
            />
            <span className="max-w-32 truncate">{normalizedRole}</span>
          </>
        ) : (
          <>
            <Plus className="size-3" aria-hidden="true" />
            <span>Role</span>
          </>
        )}
      </button>

      {open && (
        <form
          onSubmit={handleSubmit}
          className="absolute left-0 top-full z-40 mt-1.5 w-56 rounded-xl border border-slate-200 bg-white p-3 shadow-panel"
        >
          <label className="block text-[11px] font-medium text-slate-500">
            Role
            <input
              ref={inputRef}
              list={listId}
              value={draft}
              maxLength={64}
              placeholder="e.g. Backend"
              onChange={(event) => setDraft(event.target.value)}
              className="mt-1 block w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-ink outline-none focus:border-accent focus:ring-2 focus:ring-accent/15"
            />
            <datalist id={listId}>
              {suggestions.map((item) => (
                <option key={item} value={item} />
              ))}
            </datalist>
          </label>
          {error && <p className="mt-1.5 text-[11px] text-[#b42318]">{error}</p>}
          <div className="mt-2.5 flex items-center justify-between gap-2">
            {normalizedRole ? (
              <button
                type="button"
                disabled={saving}
                onClick={() => void commit(null)}
                className="text-[11px] font-medium text-slate-500 transition hover:text-[#b42318] disabled:opacity-50"
              >
                Clear
              </button>
            ) : (
              <span />
            )}
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                disabled={saving}
                onClick={() => setOpen(false)}
                className="rounded-lg px-2 py-1 text-[11px] font-medium text-slate-600 hover:bg-slate-100 disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={saving}
                className="rounded-lg bg-heading px-2.5 py-1 text-[11px] font-medium text-white transition hover:bg-[#103653] disabled:opacity-50"
              >
                Save
              </button>
            </div>
          </div>
        </form>
      )}
    </div>
  );
}
