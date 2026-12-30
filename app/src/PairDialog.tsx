import { useEffect, useRef, useState } from "react";
import { api, asUiError, frError, type FoundAgent } from "./api";
import { Button, Icon, IconButton, Sheet, Spinner, cx, inputClass } from "./ui";

const MANUAL = "manual";

/** Pair with a PC: pick it on the LAN (or type its address), then its PIN. */
export function PairDialog({ onClose, onPaired }: { onClose: () => void; onPaired: () => void }) {
  const [found, setFound] = useState<FoundAgent[] | null>(null);
  // The chosen PC's address, or MANUAL for the typed one.
  const [choice, setChoice] = useState<string>("");
  const [manual, setManual] = useState("");
  const [pin, setPin] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{ field: "pc" | "pin"; text: string } | null>(null);
  const pinRef = useRef<HTMLInputElement>(null);
  const manualRef = useRef<HTMLInputElement>(null);

  const search = () => {
    setFound(null);
    api
      .discover()
      .then((list) => {
        setFound(list);
        setChoice((c) => (c && c !== MANUAL && !list.some((f) => f.addr === c) ? "" : c) || list[0]?.addr || MANUAL);
      })
      .catch(() => {
        setFound([]);
        setChoice(MANUAL);
      });
  };
  useEffect(search, []);

  const addr = (choice === MANUAL ? manual : choice).trim();
  const ready = addr !== "" && pin.length === 6 && !busy;

  const submit = async () => {
    if (!ready) return;
    setBusy(true);
    setError(null);
    try {
      await api.pair(addr, pin);
      onPaired();
    } catch (err) {
      const e = asUiError(err);
      if (e.code === "pairing_failed") {
        setPin("");
        setError({ field: "pin", text: frError(e) });
        pinRef.current?.focus();
      } else {
        setError({ field: "pc", text: frError(e) });
      }
    } finally {
      setBusy(false);
    }
  };

  // The sixth digit pairs; no need to reach for the button.
  useEffect(() => {
    if (pin.length === 6 && addr) submit();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pin]);

  const pick = (value: string) => {
    setChoice(value);
    setError(null);
    if (value === MANUAL) setTimeout(() => manualRef.current?.focus());
    else pinRef.current?.focus();
  };

  return (
    <Sheet title="Appairer un PC" onClose={onClose}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <section className="flex flex-col gap-1.5">
          <div className="flex h-6.5 items-center justify-between">
            <span className="text-xs text-ink-2">PC</span>
            <IconButton type="button" label="Chercher à nouveau" onClick={search} disabled={found === null || busy}>
              <Icon name="restart" size={13} />
            </IconButton>
          </div>

          <div role="radiogroup" aria-label="PC" className="overflow-hidden rounded-control border border-line-strong">
            {found === null ? (
              <Row muted>
                <Spinner className="size-2.5 text-ink-3" />
                <span>Recherche sur le réseau local…</span>
              </Row>
            ) : found.length === 0 ? (
              <Row muted>
                <Icon name="desktop" size={16} />
                <span className="min-w-0">
                  Aucun PC détecté.
                  <span className="block text-xs">
                    Agent arrêté, réseau Windows en Public, ou accès au réseau local refusé à paddock (Réglages Système, Confidentialité).
                  </span>
                </span>
              </Row>
            ) : (
              found.map((f) => (
                <Choice key={f.addr} selected={choice === f.addr} onSelect={() => pick(f.addr)}>
                  <Icon name="desktop" size={16} className="shrink-0" />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-base text-ink">{f.name}</span>
                    {f.fingerprint && (
                      <span className="block font-mono text-xs text-ink-3" title="Début de l'empreinte du certificat">
                        {groups(f.fingerprint)}
                      </span>
                    )}
                  </span>
                  <span className="font-mono text-xs text-ink-3">{f.addr}</span>
                </Choice>
              ))
            )}
            {found !== null && found.length > 0 && (
              <Choice selected={choice === MANUAL} onSelect={() => pick(MANUAL)}>
                <Icon name="plus" size={16} className="shrink-0" />
                <span className="flex-1 text-base">Autre adresse</span>
              </Choice>
            )}
          </div>

          {choice === MANUAL && found !== null && (
            <input
              ref={manualRef}
              className={cx(inputClass, "h-8 font-mono")}
              placeholder="192.168.1.20 ou pc.local"
              value={manual}
              onChange={(e) => {
                setManual(e.target.value);
                setError(null);
              }}
              aria-label="Adresse du PC"
              autoFocus={found.length === 0}
              spellCheck={false}
            />
          )}
          {error?.field === "pc" && <p className="text-sm text-bad">{error.text}</p>}
        </section>

        <section className="flex flex-col gap-1.5">
          <span className="text-xs text-ink-2">PIN</span>
          <PinInput
            ref={pinRef}
            value={pin}
            invalid={error?.field === "pin"}
            disabled={busy}
            onChange={(v) => {
              setPin(v);
              if (error?.field === "pin") setError(null);
            }}
          />
          {error?.field === "pin" ? (
            <p className="text-sm text-bad">{error.text}</p>
          ) : (
            <p className="text-xs text-ink-3">Menu de l'icône Paddock sur le PC, dans la zone de notification.</p>
          )}
        </section>

        <div className="flex justify-end gap-2">
          <Button type="button" onClick={onClose}>
            Annuler
          </Button>
          <Button variant="primary" disabled={!ready}>
            {busy && <Spinner className="size-2.5" />}
            {busy ? "Appairage…" : "Appairer"}
          </Button>
        </div>
      </form>
    </Sheet>
  );
}

function Row({ muted, children }: { muted?: boolean; children: React.ReactNode }) {
  return <div className={cx("flex min-h-11 items-center gap-2.5 px-3 py-2 text-sm", muted && "text-ink-3")}>{children}</div>;
}

function Choice({ selected, onSelect, children }: { selected: boolean; onSelect: () => void; children: React.ReactNode }) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      onClick={onSelect}
      className={cx(
        "flex min-h-11 w-full items-center gap-2.5 border-b border-line px-3 py-2 text-left transition-colors last:border-b-0",
        selected ? "bg-selected text-ink" : "text-ink-2 hover:bg-hover",
      )}
    >
      {children}
      <Icon name="check" size={14} className={cx("shrink-0", selected ? "text-ink" : "invisible")} />
    </button>
  );
}

/** Six digit cells over one real input, so typing, pasting and deleting behave as in any field. */
function PinInput({
  ref,
  value,
  invalid,
  disabled,
  onChange,
}: {
  ref: React.Ref<HTMLInputElement>;
  value: string;
  invalid: boolean;
  disabled: boolean;
  onChange: (v: string) => void;
}) {
  const [focused, setFocused] = useState(false);
  return (
    <div className="relative flex w-fit items-center gap-1.5">
      {[0, 1, 2, 3, 4, 5].map((i) => (
        <span
          key={i}
          aria-hidden
          className={cx(
            "flex h-10 w-8.5 items-center justify-center rounded-control border bg-sunken font-mono text-lg text-ink transition-colors",
            i === 3 && "ml-3",
            invalid
              ? "border-bad/60"
              : focused && (i === value.length || (i === 5 && value.length === 6))
                ? "border-white/40"
                : "border-line-strong",
          )}
        >
          {value[i] ?? (focused && i === value.length ? <span className="h-4.5 w-px animate-pulse bg-ink-2" /> : "")}
        </span>
      ))}
      <input
        ref={ref}
        value={value}
        onChange={(e) => onChange(e.target.value.replace(/\D/g, "").slice(0, 6))}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        disabled={disabled}
        inputMode="numeric"
        autoComplete="one-time-code"
        autoFocus
        aria-label="PIN"
        aria-invalid={invalid}
        className="absolute inset-0 cursor-text bg-transparent text-transparent caret-transparent outline-none selection:bg-transparent"
      />
    </div>
  );
}

/** "78b5c8a1bbea80b5" → "78b5 c8a1 bbea 80b5". */
function groups(hex: string): string {
  return hex.match(/.{1,4}/g)?.join(" ") ?? hex;
}
