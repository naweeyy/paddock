// Shared interface pieces. Every control is 26 px high with a 7 px radius;
// there is one primary (white) button per screen, the rest are gray.
import { useEffect, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from "react";
import { ask as nativeAsk, message as nativeMessage } from "@tauri-apps/plugin-dialog";

export function cx(...parts: (string | false | null | undefined)[]): string {
  return parts.filter(Boolean).join(" ");
}

export type Variant = "primary" | "secondary" | "danger" | "ghost";

const VARIANT: Record<Variant, string> = {
  primary: "bg-primary font-medium text-on-primary enabled:hover:bg-primary-hover",
  secondary: "bg-white/[0.08] text-ink enabled:hover:bg-white/[0.12] enabled:active:bg-white/[0.16]",
  danger: "text-bad shadow-[inset_0_0_0_1px_rgb(239_91_91/0.45)] enabled:hover:bg-bad/10",
  ghost: "text-ink-2 enabled:hover:bg-hover enabled:hover:text-ink",
};

/** Disabled buttons look the same whatever their variant: quiet gray. */
const DISABLED = "disabled:bg-white/[0.04] disabled:text-ink-3 disabled:shadow-none disabled:font-normal";

export function Button({
  variant = "secondary",
  className,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: Variant }) {
  return (
    <button
      {...rest}
      className={cx(
        "inline-flex h-6.5 shrink-0 items-center justify-center gap-1.5 rounded-control px-3 text-sm whitespace-nowrap transition-colors",
        VARIANT[variant],
        DISABLED,
        variant === "ghost" && "disabled:bg-transparent",
        className,
      )}
    />
  );
}

export function IconButton({
  label,
  pressed,
  className,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; pressed?: boolean }) {
  return (
    <button
      {...rest}
      aria-label={label}
      aria-pressed={pressed}
      title={label}
      className={cx(
        "inline-flex size-6.5 shrink-0 items-center justify-center rounded-control transition-colors disabled:text-ink-3",
        pressed ? "bg-white/[0.14] text-ink" : "text-ink-2 enabled:hover:bg-hover enabled:hover:text-ink",
        className,
      )}
    />
  );
}

export function Switch({
  checked,
  onChange,
  label,
  hint,
  disabled = false,
}: {
  checked: boolean;
  onChange: () => void;
  label: string;
  hint?: string;
  disabled?: boolean;
}) {
  return (
    <label className={cx("flex items-center gap-2 text-sm", disabled ? "text-ink-3" : "text-ink-2")} title={hint}>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        disabled={disabled}
        onClick={onChange}
        className={cx("relative h-4 w-[28px] rounded-full transition-colors disabled:opacity-40", checked ? "bg-ok" : "bg-white/15")}
      >
        <span
          className={cx(
            "absolute top-0.5 left-0 size-3 rounded-full bg-white transition-transform",
            checked ? "translate-x-[14px]" : "translate-x-0.5",
          )}
        />
      </button>
      <span className={checked ? "text-ink" : undefined}>{label}</span>
    </label>
  );
}

export function Segmented<T extends string>({
  value,
  onChange,
  items,
}: {
  value: T;
  onChange: (v: T) => void;
  items: { id: T; label: string }[];
}) {
  return (
    <div role="tablist" className="flex rounded-control bg-white/[0.05] p-0.5">
      {items.map((it) => (
        <button
          key={it.id}
          role="tab"
          aria-selected={value === it.id}
          onClick={() => onChange(it.id)}
          className={cx(
            "h-5.5 flex-1 rounded-[5px] px-3 text-sm transition-colors",
            value === it.id ? "bg-white/[0.12] text-ink" : "text-ink-2 hover:text-ink",
          )}
        >
          {it.label}
        </button>
      ))}
    </div>
  );
}

export function Spinner({ className }: { className?: string }) {
  return (
    <span
      aria-label="En cours"
      className={cx("inline-block size-3 shrink-0 animate-spin-slow rounded-full border-[1.5px] border-current border-t-transparent", className)}
    />
  );
}

export type Tone = "ok" | "warn" | "bad" | "off";

export const TONE_TEXT: Record<Tone, string> = {
  ok: "text-ok",
  warn: "text-warn",
  bad: "text-bad",
  off: "text-ink-3",
};

/** A state as a small glyph in its tone (no colored dots). */
export function StateIcon({ name, tone, size = 13, className }: { name: string; tone: Tone; size?: number; className?: string }) {
  return <Icon name={name} size={size} className={cx("shrink-0", TONE_TEXT[tone], className)} />;
}

/** The tone of a server's run state, in its text. */
export const RUN_TONE: Record<string, Tone> = { running: "ok", starting: "warn", stopping: "warn", stopped: "off" };

/** A quiet centered message for empty, loading or failed panels. */
export function Empty({ title, children }: { title?: string; children?: ReactNode }) {
  return (
    <div className="flex h-full min-h-24 flex-col items-center justify-center gap-1 px-6 text-center font-sans">
      {title && <p className="text-base text-ink-2">{title}</p>}
      {children && <div className="max-w-sm text-sm text-ink-3">{children}</div>}
    </div>
  );
}

export function Code({ children }: { children: ReactNode }) {
  return <code className="selectable rounded bg-white/[0.08] px-1 py-px font-mono text-xs text-ink">{children}</code>;
}

/** Popover menu under a "…" button. */
export interface MenuItem {
  label: string;
  onSelect: () => void;
  danger?: boolean;
  disabled?: boolean;
  /** Shown with a check mark (a choice among items). */
  checked?: boolean;
  /** A line above this item. */
  separator?: boolean;
}

export function MenuButton({
  label,
  items,
  up = false,
  className,
  trigger,
}: {
  label: string;
  items: MenuItem[];
  up?: boolean;
  className?: string;
  /** Text button instead of the "…" icon. */
  trigger?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && setOpen(false);
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", esc);
    };
  }, [open]);
  return (
    <div className={cx("relative", className)} ref={ref}>
      {trigger ? (
        <button
          aria-label={label}
          title={label}
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
          className={cx(
            "flex h-5.5 items-center gap-1 rounded-md px-1.5 text-xs",
            open ? "bg-selected text-ink" : "text-ink-3 hover:bg-hover hover:text-ink-2",
          )}
        >
          {trigger}
          <Icon name="chevron" size={10} />
        </button>
      ) : (
        <IconButton label={label} pressed={open} onClick={() => setOpen((o) => !o)} aria-expanded={open}>
          <Icon name="ellipsis" />
        </IconButton>
      )}
      {open && (
        <div
          role="menu"
          className={cx(
            "absolute right-0 z-30 min-w-48 rounded-panel border border-line-strong bg-raised p-1 shadow-[0_12px_32px_rgb(0_0_0/0.5)]",
            up ? "bottom-full mb-1" : "top-full mt-1",
          )}
        >
          {items.map((it) => (
            <div key={it.label}>
            {it.separator && <div className="mx-1 my-1 h-px bg-line-strong" />}
            <button
              role={it.checked === undefined ? "menuitem" : "menuitemradio"}
              aria-checked={it.checked}
              disabled={it.disabled}
              onClick={() => {
                setOpen(false);
                it.onSelect();
              }}
              className={cx(
                "flex h-6.5 w-full items-center gap-2 rounded-[5px] px-2.5 text-left text-sm whitespace-nowrap enabled:hover:bg-white/[0.08] disabled:text-ink-3",
                it.danger ? "text-bad" : "text-ink",
              )}
            >
              {it.checked !== undefined && (
                <span className="w-3 shrink-0">{it.checked && <Icon name="check" size={12} />}</span>
              )}
              {it.label}
            </button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

/** A sheet that drops from the top of the window. */
export function Sheet({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div className="fixed inset-0 z-40 flex justify-center bg-black/50 pt-12" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className="h-fit max-h-[calc(100vh-72px)] w-[440px] animate-sheet overflow-auto rounded-panel border border-line-strong bg-raised p-4 shadow-[0_24px_64px_rgb(0_0_0/0.6)]"
      >
        <h2 className="mb-3 text-lg font-medium">{title}</h2>
        {children}
      </div>
    </div>
  );
}

export function Field({ label, children, hint }: { label: string; children: ReactNode; hint?: ReactNode }) {
  return (
    <label className="flex flex-col gap-1.5">
      <span className="text-xs text-ink-2">{label}</span>
      {children}
      {hint && <span className="text-xs text-ink-3">{hint}</span>}
    </label>
  );
}

export const inputClass =
  "h-7 w-full rounded-control border border-line-strong bg-sunken px-2.5 text-sm text-ink placeholder:text-ink-3 focus:border-white/35 focus:outline-none focus-visible:outline-none";

/** Native confirmation sheet. */
export function ask(message: string, okLabel: string): Promise<boolean> {
  return nativeAsk(message, { title: "Paddock", kind: "warning", okLabel, cancelLabel: "Annuler" });
}

export function tell(message: string): Promise<void> {
  return nativeMessage(message, { title: "Paddock", kind: "info", buttons: { ok: "OK" } }).then(() => undefined);
}

const PATHS: Record<string, ReactNode> = {
  plus: <path d="M8 3.5v9M3.5 8h9" />,
  chevron: <path d="m4.5 6.5 3.5 3.5 3.5-3.5" />,
  chevronRight: <path d="m6.5 4.5 3.5 3.5-3.5 3.5" />,
  undo: <path d="M5.5 4 3 6.5 5.5 9M3.5 6.5h6a3 3 0 0 1 0 6H7" />,
  file: <path d="M4.5 2.5h4.5l2.5 2.5v8.5h-7zM9 2.5V5h2.5" />,
  ellipsis: (
    <>
      <circle cx="3.5" cy="8" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="8" cy="8" r="1.1" fill="currentColor" stroke="none" />
      <circle cx="12.5" cy="8" r="1.1" fill="currentColor" stroke="none" />
    </>
  ),
  desktop: (
    <>
      <rect x="2" y="2.5" width="12" height="8.5" rx="1.2" />
      <path d="M6 13.5h4M8 11v2.5" />
    </>
  ),
  upload: <path d="M8 12.5v-9M4.5 7 8 3.5 11.5 7" />,
  download: <path d="M8 3.5v9M4.5 9 8 12.5 11.5 9" />,
  restart: (
    <>
      <path d="M12.8 8a4.8 4.8 0 1 1-1.4-3.4" />
      <path d="M12 2.5v2.6H9.4" />
    </>
  ),
  check: <path d="m3.5 8.5 3 3 6-7" />,
  play: <path d="M5 3.5v9l7-4.5z" />,
  branch: (
    <>
      <circle cx="5" cy="3.8" r="1.5" />
      <circle cx="5" cy="12.2" r="1.5" />
      <circle cx="11" cy="5.5" r="1.5" />
      <path d="M5 5.3v5.4M11 7c0 2.5-6 1.8-6 3.7" />
    </>
  ),
  power: <path d="M8 2.5v5M11.2 4.6a5 5 0 1 1-6.4 0" />,
  bolt: <path d="M9 1.8 3.8 9h3.7L7 14.2 12.2 7H8.5z" />,
  history: (
    <>
      <path d="M2.8 8a5.2 5.2 0 1 0 1.5-3.7" />
      <path d="M2.5 2.8v2.6h2.6M8 5.2v3l2 1.3" />
    </>
  ),
  link: <path d="M6.8 9.2a2.6 2.6 0 0 0 3.7 0l2-2a2.6 2.6 0 0 0-3.7-3.7l-.7.7M9.2 6.8a2.6 2.6 0 0 0-3.7 0l-2 2a2.6 2.6 0 0 0 3.7 3.7l.7-.7" />,
  search: (
    <>
      <circle cx="7" cy="7" r="4" />
      <path d="m10 10 3 3" />
    </>
  ),
  close: <path d="m4.5 4.5 7 7M11.5 4.5l-7 7" />,
  alert: (
    <>
      <path d="M8 2.5 14 13H2z" />
      <path d="M8 6.5v3M8 11.2v.1" />
    </>
  ),
  offline: (
    <>
      <circle cx="8" cy="8" r="5" />
      <path d="m4.5 11.5 7-7" />
    </>
  ),
  stop: <rect x="4" y="4" width="8" height="8" rx="1" />,
  external: <path d="M9.5 2.5h4v4M13.5 2.5 8 8M11.5 9.5v3a1 1 0 0 1-1 1h-7a1 1 0 0 1-1-1v-7a1 1 0 0 1 1-1h3" />,
};

export function Icon({ name, size = 15, className }: { name: string; size?: number; className?: string }) {
  return (
    <svg
      viewBox="0 0 16 16"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={cx("shrink-0", className)}
    >
      {PATHS[name]}
    </svg>
  );
}
