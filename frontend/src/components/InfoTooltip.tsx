import { HelpCircle } from "lucide-react";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

interface InfoTooltipProps {
  text: string;
  title?: string;
  details?: string;
  ariaLabel?: string;
}

const TOOLTIP_WIDTH = 288;
const VIEWPORT_MARGIN = 12;

export function InfoTooltip({ text, title, details, ariaLabel }: InfoTooltipProps) {
  const buttonRef = useRef<HTMLButtonElement>(null);
  const tooltipId = useId();
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<{ top: number; left: number; above: boolean }>({
    top: 0,
    left: 0,
    above: true,
  });

  const updatePosition = useCallback(() => {
    const rect = buttonRef.current?.getBoundingClientRect();
    if (!rect) return;
    const above = rect.top > 150;
    const maxLeft = Math.max(VIEWPORT_MARGIN, window.innerWidth - TOOLTIP_WIDTH - VIEWPORT_MARGIN);
    const desiredLeft = rect.left + rect.width / 2 - TOOLTIP_WIDTH / 2;
    const left = Math.min(maxLeft, Math.max(VIEWPORT_MARGIN, desiredLeft));
    const top = above ? rect.top - 8 : rect.bottom + 8;
    setPosition({ top, left, above });
  }, []);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;
    const handleKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    const handlePointerDown = (event: MouseEvent) => {
      if (buttonRef.current && !buttonRef.current.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    const handleScrollOrResize = () => updatePosition();

    document.addEventListener("keydown", handleKey);
    document.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("scroll", handleScrollOrResize, true);
    window.addEventListener("resize", handleScrollOrResize);
    return () => {
      document.removeEventListener("keydown", handleKey);
      document.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("scroll", handleScrollOrResize, true);
      window.removeEventListener("resize", handleScrollOrResize);
    };
  }, [open, updatePosition]);

  return (
    <>
      <button
        ref={buttonRef}
        type="button"
        aria-label={ariaLabel ?? (title ? `About ${title}` : "More information")}
        aria-describedby={open ? tooltipId : undefined}
        onMouseEnter={() => setOpen(true)}
        onMouseLeave={() => setOpen(false)}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onClick={(event) => {
          event.stopPropagation();
          setOpen((current) => !current);
        }}
        className="inline-flex shrink-0 cursor-help items-center justify-center rounded-full p-0.5 text-slate-400 transition hover:text-slate-600 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent"
      >
        <HelpCircle className="size-3.5" aria-hidden="true" />
      </button>
      {open &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            id={tooltipId}
            role="tooltip"
            style={{
              top: position.top,
              left: position.left,
              width: TOOLTIP_WIDTH,
              transform: position.above ? "translateY(-100%)" : undefined,
            }}
            className="pointer-events-none fixed z-50 rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-left text-xs leading-relaxed text-slate-600 shadow-lg shadow-slate-900/10"
          >
            {title && <p className="mb-1 font-semibold text-ink">{title}</p>}
            <p>{text}</p>
            {details && <p className="mt-1.5 text-[11px] text-slate-400">{details}</p>}
          </div>,
          document.body,
        )}
    </>
  );
}
