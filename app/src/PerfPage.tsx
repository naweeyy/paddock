import { useEffect, useMemo, useRef, useState } from "react";
import { api, asUiError, frError, type Hitch, type PerfData, type PerfSample, type ServerInfo } from "./api";
import { bytes, clock } from "./format";
import { Empty, Spinner, cx } from "./ui";

interface Props {
  server: ServerInfo | null;
  connected: boolean;
}

const WINDOW_MS = 10 * 60 * 1000;
const POLL_MS = 2000;
const GAP_MS = 3500;

type Point = { t: number; v: number | null };

function ms(v: number): string {
  return `${v < 10 ? v.toFixed(1).replace(".", ",") : Math.round(v)} ms`;
}

function pct(v: number): string {
  return `${v < 10 ? v.toFixed(1).replace(".", ",") : Math.round(v)} %`;
}

/** Breaks a series where seconds are missing, so a stopped server leaves a gap. */
function withGaps(samples: PerfSample[], pick: (s: PerfSample) => number | undefined): Point[] {
  const out: Point[] = [];
  let last = 0;
  for (const s of samples) {
    if (last && s.ts_ms - last > GAP_MS) out.push({ t: last + 1, v: null });
    out.push({ t: s.ts_ms, v: pick(s) ?? null });
    last = s.ts_ms;
  }
  return out;
}

function path(points: Point[], x: (t: number) => number, y: (v: number) => number): string {
  let d = "";
  let pen = false;
  for (const p of points) {
    if (p.v === null) {
      pen = false;
      continue;
    }
    d += `${pen ? "L" : "M"}${x(p.t).toFixed(1)},${y(p.v).toFixed(1)}`;
    pen = true;
  }
  return d;
}

/** The area under `top`, in runs that skip missing seconds. */
function area(top: Point[], x: (t: number) => number, y: (v: number) => number, base: number): string {
  let d = "";
  let run: Point[] = [];
  const flush = () => {
    if (run.length > 1) {
      d += `M${x(run[0].t).toFixed(1)},${base}`;
      for (const p of run) d += `L${x(p.t).toFixed(1)},${y(p.v as number).toFixed(1)}`;
      d += `L${x(run[run.length - 1].t).toFixed(1)},${base}Z`;
    }
    run = [];
  };
  for (const p of top) {
    if (p.v === null) flush();
    else run.push(p);
  }
  flush();
  return d;
}

function niceMax(v: number): number {
  if (v <= 0) return 1;
  const step = 10 ** Math.floor(Math.log10(v));
  for (const m of [1, 2, 2.5, 5, 10]) if (m * step >= v) return m * step;
  return 10 * step;
}

interface ChartProps {
  title: string;
  line: Point[];
  band?: Point[];
  legend?: [string, string];
  format: (v: number) => string;
  floor: number;
  /** Round the scale in this unit (1 MiB for memory). */
  unit?: number;
  now: number;
  hitches?: Hitch[];
}

const H = 132;
const PAD = { top: 10, right: 12, bottom: 20, left: 52 };

/** One measure over the last ten minutes, with a crosshair. */
function Chart({ title, line, band, legend, format, floor, unit = 1, now, hitches }: ChartProps) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(600);
  const [hover, setHover] = useState<number | null>(null);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => setWidth(Math.max(200, Math.floor(e.contentRect.width))));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const start = now - WINDOW_MS;
  const values = [...line, ...(band ?? [])].filter((p) => p.v !== null && p.t >= start).map((p) => p.v as number);
  const top = niceMax(Math.max(floor, ...values) / unit) * unit;
  const plotW = width - PAD.left - PAD.right;
  const plotH = H - PAD.top - PAD.bottom;
  const x = (t: number) => PAD.left + ((t - start) / WINDOW_MS) * plotW;
  const y = (v: number) => PAD.top + plotH - (Math.min(v, top) / top) * plotH;
  const base = PAD.top + plotH;
  const shown = line.filter((p) => p.t >= start);
  const at = hover === null ? null : shown.reduce<Point | null>((best, p) => (best === null || Math.abs(p.t - hover) < Math.abs(best.t - hover) ? p : best), null);
  const bandAt = at && band ? band.find((p) => p.t === at.t) : undefined;

  const onMove = (e: React.PointerEvent<SVGSVGElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    const px = e.clientX - r.left;
    if (px < PAD.left || px > width - PAD.right) return setHover(null);
    setHover(start + ((px - PAD.left) / plotW) * WINDOW_MS);
  };

  return (
    <section className="flex flex-col gap-1.5">
      <div className="flex items-baseline gap-3 px-1">
        <h3 className="text-xs text-ink-2">{title}</h3>
        {legend && (
          <span className="flex items-center gap-3 text-xs text-ink-3">
            <span className="flex items-center gap-1.5">
              <span className="h-0.5 w-3 rounded-full bg-ink" />
              {legend[0]}
            </span>
            <span className="flex items-center gap-1.5">
              <span className="size-2.5 rounded-sm bg-white/15" />
              {legend[1]}
            </span>
          </span>
        )}
      </div>
      <div ref={box} className="relative">
        <svg width={width} height={H} className="block" onPointerMove={onMove} onPointerLeave={() => setHover(null)}>
          {[0, 0.5, 1].map((f) => (
            <g key={f}>
              <line x1={PAD.left} x2={width - PAD.right} y1={y(top * f)} y2={y(top * f)} stroke="var(--color-line)" />
              <text x={PAD.left - 8} y={y(top * f)} dy="0.32em" textAnchor="end" className="fill-ink-3 text-[10px] tabular-nums">
                {format(top * f)}
              </text>
            </g>
          ))}
          {[10, 5, 0].map((m) => (
            <text key={m} x={x(now - m * 60000)} y={H - 4} textAnchor={m === 0 ? "end" : m === 10 ? "start" : "middle"} className="fill-ink-3 text-[10px]">
              {m === 0 ? "maintenant" : `il y a ${m} min`}
            </text>
          ))}
          {hitches
            ?.filter((h) => h.ts_ms >= start)
            .map((h, i) => (
              <line key={i} x1={x(h.ts_ms)} x2={x(h.ts_ms)} y1={PAD.top} y2={base} stroke="var(--color-warn)" strokeOpacity={0.55} strokeDasharray="2 3" />
            ))}
          {band && <path d={area(band.filter((p) => p.t >= start), x, y, base)} fill="rgb(255 255 255 / 0.12)" />}
          <path d={path(shown, x, y)} fill="none" stroke="var(--color-ink)" strokeWidth={2} strokeLinejoin="round" strokeLinecap="round" />
          {at && (
            <g>
              <line x1={x(at.t)} x2={x(at.t)} y1={PAD.top} y2={base} stroke="var(--color-line-strong)" />
              {at.v !== null && <circle cx={x(at.t)} cy={y(at.v)} r={4} fill="var(--color-ink)" stroke="var(--color-bg)" strokeWidth={2} />}
            </g>
          )}
        </svg>
        {at && (
          <div
            className="pointer-events-none absolute top-1 rounded-control border border-line-strong bg-raised px-2 py-1 text-xs shadow-lg"
            style={x(at.t) > width / 2 ? { right: width - x(at.t) + 10 } : { left: x(at.t) + 10 }}
          >
            <div className="text-ink-3 tabular-nums">{clock(at.t)}</div>
            <div className="tabular-nums text-ink">{at.v === null ? "pas de mesure" : format(at.v)}</div>
            {legend && bandAt?.v != null && (
              <div className="tabular-nums text-ink-2">
                {legend[1]} : {format(bandAt.v)}
              </div>
            )}
          </div>
        )}
      </div>
    </section>
  );
}

function Tile({ label, value, sub }: { label: string; value: string; sub?: string }) {
  return (
    <div className="flex min-w-0 flex-1 flex-col gap-0.5 rounded-panel border border-line bg-sunken px-3 py-2.5">
      <span className="text-xs text-ink-3">{label}</span>
      <span className="text-xl tabular-nums">{value}</span>
      <span className="truncate text-xs text-ink-3">{sub ?? "\u00a0"}</span>
    </div>
  );
}

export function PerfPage({ server, connected }: Props) {
  const serverId = server?.id ?? null;
  const running = server?.run === "running" || server?.run === "starting";
  const [data, setData] = useState<PerfData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());

  useEffect(() => {
    setData(null);
    setError(null);
  }, [serverId]);

  useEffect(() => {
    if (!serverId || !connected) return;
    let stop = false;
    const tick = async () => {
      try {
        const d = await api.perf(serverId);
        if (stop) return;
        setData(d);
        setError(null);
      } catch (e) {
        if (!stop) setError(frError(asUiError(e)));
      }
      if (!stop) setNow(Date.now());
    };
    tick();
    const id = setInterval(tick, POLL_MS);
    return () => {
      stop = true;
      clearInterval(id);
    };
  }, [serverId, connected]);

  const series = useMemo(() => {
    const s = data?.samples ?? [];
    return {
      avg: withGaps(s, (p) => p.tick_avg_ms),
      max: withGaps(s, (p) => p.tick_max_ms),
      cpu: withGaps(s, (p) => p.cpu),
      memory: withGaps(s, (p) => p.memory),
    };
  }, [data]);

  if (!server) return <Empty>Aucun serveur</Empty>;
  if (!connected) return <Empty>PC hors ligne</Empty>;
  if (!data) {
    return error ? (
      <Empty title="Mesures indisponibles">{error}</Empty>
    ) : (
      <div className="flex justify-center pt-8">
        <Spinner className="size-3 text-ink-3" />
      </div>
    );
  }

  const recent = data.samples.filter((s) => s.ts_ms >= now - 10_000);
  const avgOf = (pick: (s: PerfSample) => number | undefined) => {
    const v = recent.map(pick).filter((n): n is number => n !== undefined);
    return v.length ? v.reduce((a, b) => a + b, 0) / v.length : null;
  };
  const tickNow = avgOf((s) => s.tick_avg_ms);
  const worstNow = recent.reduce<number | null>((m, s) => (s.tick_max_ms === undefined ? m : Math.max(m ?? 0, s.tick_max_ms)), null);
  const cpuNow = avgOf((s) => s.cpu);
  const memNow = [...recent].reverse().find((s) => s.memory !== undefined)?.memory ?? null;
  const hitches = data.hitches.filter((h) => h.ts_ms >= now - WINDOW_MS);
  const memFloor = Math.max(...data.samples.map((s) => s.memory ?? 0), 256 * 1024 * 1024);

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto flex max-w-[1100px] flex-col gap-5 p-4">
        {!running && data.samples.length === 0 && <p className="text-xs text-ink-3">Serveur arrêté : les mesures commencent à son démarrage.</p>}
        {error && <p className="text-xs text-bad">{error}</p>}
        <div className="flex gap-3">
          <Tile label="Tick des scripts" value={tickNow === null ? "—" : ms(tickNow)} sub={worstNow === null ? undefined : `pire sur 10 s : ${ms(worstNow)}`} />
          <Tile label="CPU" value={cpuNow === null ? "—" : pct(cpuNow)} sub={`du PC, ${data.cpus} processeurs logiques`} />
          <Tile label="Mémoire" value={memNow === null ? "—" : bytes(memNow)} sub={data.memory ? `sur ${bytes(data.memory)}` : undefined} />
          <Tile label="Hitchs" value={String(hitches.length)} sub="ces 10 dernières minutes" />
        </div>

        <Chart
          title="Temps entre deux ticks des scripts"
          line={series.avg}
          band={series.max}
          legend={["moyenne", "pire"]}
          format={ms}
          floor={50}
          now={now}
          hitches={hitches}
        />
        <Chart title="CPU, en % du PC" line={series.cpu} format={pct} floor={10} now={now} />
        <Chart title="Mémoire" line={series.memory} format={(v) => bytes(Math.round(v))} floor={memFloor} unit={1024 * 1024} now={now} />

        <p className="text-xs text-ink-3">
          Le tick est mesuré par paddock-bridge, dans le serveur. CPU et mémoire comptent tous les processus FXServer de ce serveur, txAdmin compris. Les traits orange marquent les hitchs.
        </p>

        <section className="flex flex-col gap-1.5">
          <h3 className="px-1 text-xs text-ink-2">Hitchs signalés par FXServer</h3>
          {data.hitches.length === 0 ? (
            <p className="px-1 text-xs text-ink-3">Aucun depuis le démarrage de l'agent.</p>
          ) : (
            <table className="w-full text-xs">
              <thead className="text-left text-ink-3">
                <tr className="border-b border-line">
                  <th className="px-1 py-1 font-normal">Heure</th>
                  <th className="px-1 py-1 font-normal">Thread</th>
                  <th className="px-1 py-1 text-right font-normal">Durée</th>
                </tr>
              </thead>
              <tbody>
                {[...data.hitches].reverse().slice(0, 50).map((h, i) => (
                  <tr key={i} className="border-b border-line/50">
                    <td className="px-1 py-1 tabular-nums text-ink-2">{clock(h.ts_ms)}</td>
                    <td className="px-1 py-1 font-mono text-ink-2">{h.thread}</td>
                    <td className={cx("px-1 py-1 text-right tabular-nums", h.ms >= 1000 ? "text-bad" : "text-warn")}>{ms(h.ms)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </section>
      </div>
    </div>
  );
}
