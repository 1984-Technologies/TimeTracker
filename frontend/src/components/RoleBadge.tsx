import { Plus } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { createPortal } from "react-dom";
import { normalizeRoleKey, roleColor } from "../roles";

interface RoleBadgeProps {
  role: string | null | undefined;
  suggestions?: string[];
  editable?: boolean;
  onSave?: (role: string | null) => Promise<void>;
}

const POPOVER_WIDTH = 228;
const VIEWPORT_MARGIN = 12;
const FLIP_THRESHOLD = 220;
const MAX_VISIBLE_SUGGESTIONS = 6;

export function RoleBadge({ role, suggestions = [], editable = false, onSave }: RoleBadgeProps) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState(role ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [position, setPosition] = useState<{ top: number; left: number; above: boolean }>({
    top: 0,
    left: 0,
    above: false,
  });
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLFormElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const normalizedRole = role?.trim() || null;

  const filteredSuggestions = useMemo(() => {
    const query = normalizeRoleKey(draft);
    return suggestions
      .filter((item) => {
        const key = normalizeRoleKey(item);
        if (!key) return false;
        if (query && !key.includes(query)) return false;
        return true;
      })
      .sort((a, b) => a.localeCompare(b))
      .slice(0, MAX_VISIBLE_SUGGESTIONS);
  }, [draft, suggestions]);

  useEffect(() => {
    setDraft(normalizedRole ?? "");
  }, [normalizedRole]);

  const updatePosition = useCallback(() => {
    const rect = triggerRef.current?.getBoundingClientRect();
    if (!rect) return;
    const spaceBelow = window.innerHeight - rect.bottom;
    const above = spaceBelow < FLIP_THRESHOLD && rect.top > FLIP_THRESHOLD;
    const maxLeft = Math.max(VIEWPORT_MARGIN, window.innerWidth - POPOVER_WIDTH - VIEWPORT_MARGIN);
    const left = Math.min(maxLeft, Math.max(VIEWPORT_MARGIN, rect.left));
    const top = above ? rect.top - 6 : rect.bottom + 6;
    setPosition({ top, left, above });
  }, []);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
  }, [open, updatePosition, filteredSuggestions.length]);

  useEffect(() => {
    if (!open) return;
    inputRef.current?.focus();
    function handleOutside(event: MouseEvent) {
      const target = event.target as Node;
      if (
        triggerRef.current?.contains(target) ||
        popoverRef.current?.contains(target)
      ) {
        return;
      }
      setOpen(false);
      setError(null);
    }
    function handleKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setOpen(false);
        setError(null);
      }
    }
    const handleScrollOrResize = () => updatePosition();
    document.addEventListener("mousedown", handleOutside);
    document.addEventListener("keydown", handleKey);
    window.addEventListener("scroll", handleScrollOrResize, true);
    window.addEventListener("resize", handleScrollOrResize);
    return () => {
      document.removeEventListener("mousedown", handleOutside);
      document.removeEventListener("keydown", handleKey);
      window.removeEventListener("scroll", handleScrollOrResize, true);
      window.removeEventListener("resize", handleScrollOrResize);
    };
  }, [open, updatePosition]);

  async function commit(nextRole: string | null) {
    if (!onSave) return;
    inputRef.current?.blur();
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
    <>
      <button
        ref={triggerRef}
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

      {open &&
        typeof document !== "undefined" &&
        createPortal(
          <form
            ref={popoverRef}
            onSubmit={handleSubmit}
            onClick={(event) => event.stopPropagation()}
            style={{
              top: position.top,
              left: position.left,
              width: POPOVER_WIDTH,
              transform: position.above ? "translateY(-100%)" : undefined,
            }}
            className="fixed z-50 rounded-xl border border-slate-200 bg-white p-3 shadow-panel"
          >
            <label className="block text-[11px] font-medium text-slate-500">
              Role
              <input
                ref={inputRef}
                value={draft}
                maxLength={64}
                autoComplete="off"
                spellCheck={false}
                disabled={saving}
                placeholder="e.g. Backend"
                onChange={(event) => setDraft(event.target.value)}
                className="mt-1 block w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-ink outline-none focus:border-accent focus:ring-2 focus:ring-accent/15 disabled:opacity-60"
              />
            </label>
            {filteredSuggestions.length > 0 && (
              <div className="mt-2 flex flex-wrap gap-1">
                {filteredSuggestions.map((item) => {
                  const isCurrent = normalizeRoleKey(item) === normalizeRoleKey(normalizedRole);
                  return (
                    <button
                      key={item}
                      type="button"
                      disabled={saving}
                      onClick={() => void commit(item)}
                      className={`inline-flex max-w-full items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium transition disabled:opacity-50 ${
                        isCurrent
                          ? "border-accent bg-accent/10 text-heading"
                          : "border-slate-200 bg-white text-slate-700 hover:border-accent hover:text-accent"
                      }`}
                    >
                      <span
                        className="size-1.5 shrink-0 rounded-full"
                        style={{ backgroundColor: roleColor(item) }}
                        aria-hidden="true"
                      />
                      <span className="truncate">{item}</span>
                    </button>
                  );
                })}
              </div>
            )}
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
          </form>,
          document.body,
        )}
    </>
  );
}
