import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import "./App.css";

type Status = "working" | "waiting" | "idle";
interface Session { id: string; title: string; project: string; status: Status; detail: string; last: number }
interface Question { question: string; header?: string; multiSelect?: boolean; options: { label: string; description?: string }[] }
interface Pending { id: number; session_id: string; chat: string; kind: "permission" | "question"; tool: string; input: Record<string, unknown>; created: number }
interface UsageWindow { used_percentage?: number; resets_at?: number }
interface Snapshot { sessions: Session[]; pending: Pending[]; usage: { five_hour?: UsageWindow; seven_day?: UsageWindow } }

type Tab = "overview" | "perms" | "chats" | "usage";
const EMPTY: Snapshot = { sessions: [], pending: [], usage: {} };

const TOOL_WORDS: Record<string, string> = {
  Bash: "running commands", Edit: "editing files", MultiEdit: "editing files", Write: "writing files",
  Read: "reading code", Grep: "searching code", Glob: "searching code", WebFetch: "reading the web",
  WebSearch: "searching the web", Task: "delegating work", Agent: "delegating work", TodoWrite: "planning",
};

/** 2-3 words on what a chat is doing. */
function doing(s: Session): string {
  if (s.status === "waiting") return "needs you";
  if (s.status === "idle") return "resting";
  if (s.detail.startsWith("running ")) {
    const tool = s.detail.slice(8);
    return TOOL_WORDS[tool] ?? (tool.startsWith("mcp__") ? "using a tool" : "working");
  }
  return "thinking";
}

/** At most 3 short sentences about everything, built from the statuses (no AI call). */
function summary(sessions: Session[]): string {
  if (sessions.length === 0) return "No chats active in the last 24 hours.";
  const waiting = sessions.filter((s) => s.status === "waiting");
  const working = sessions.filter((s) => s.status === "working");
  const idle = sessions.length - waiting.length - working.length;
  const parts: string[] = [];
  const busy = waiting.length + working.length;
  parts.push(busy === 0 ? "Everything is quiet." : `${busy} agent${busy > 1 ? "s" : ""} busy.`);
  const bits = [
    ...waiting.map((s) => `${s.title} needs your OK`),
    ...working.map((s) => `${s.title} is ${doing(s)}`),
  ];
  if (bits.length) parts.push(bits.slice(0, 3).join(", ") + (bits.length > 3 ? `, plus ${bits.length - 3} more` : "") + ".");
  if (idle) parts.push(`${idle} resting.`);
  return parts.join(" ");
}

function ago(ms: number): string {
  const m = Math.floor((Date.now() - ms) / 60000);
  if (m < 1) return "now";
  if (m < 60) return `${m}m`;
  return `${Math.floor(m / 60)}h`;
}

function resetText(w: UsageWindow | undefined, weekly: boolean): string {
  if (!w?.resets_at) return "";
  const at = new Date(w.resets_at * 1000);
  if (weekly) return "resets " + at.toLocaleString(undefined, { weekday: "short", hour: "2-digit", minute: "2-digit" });
  const mins = Math.max(0, Math.round((at.getTime() - Date.now()) / 60000));
  return `resets in ${Math.floor(mins / 60)}h ${mins % 60}m`;
}

function permDetail(p: Pending): string {
  const i = p.input ?? {};
  const v = i.command ?? i.file_path ?? i.url ?? i.pattern ?? i.query;
  return typeof v === "string" ? v : JSON.stringify(i).slice(0, 240);
}

function Ring({ label, w, weekly }: { label: string; w?: UsageWindow; weekly: boolean }) {
  const C = 238.76;
  const known = typeof w?.used_percentage === "number" && (w.resets_at ?? Infinity) * 1000 > Date.now();
  const used = known ? Math.round(w!.used_percentage!) : 0;
  return (
    <div className="usage-card">
      <span className="usage-label">{label}</span>
      <div className="ring">
        <svg width="92" height="92" viewBox="0 0 92 92" role="img" aria-label={`${label} limit ${known ? used + "% used" : "unknown"}`}>
          <circle cx="46" cy="46" r="38" fill="none" stroke="#2c2f37" strokeWidth="9" />
          <circle cx="46" cy="46" r="38" fill="none" stroke="var(--accent)" strokeWidth="9" strokeLinecap="round"
            strokeDasharray={C} strokeDashoffset={C * (1 - used / 100)} />
        </svg>
        <div className="ring-text"><b>{known ? `${used}%` : "–"}</b><span>used</span></div>
      </div>
      <div className="usage-foot">
        <div>{known ? `${100 - used}% left` : "no data yet"}</div>
        <small>{known ? resetText(w, weekly) : "after next reply"}</small>
      </div>
    </div>
  );
}

function QuestionCard({ p }: { p: Pending }) {
  const qs = (p.input.questions as Question[] | undefined) ?? [];
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const single = qs.length === 1 && !qs[0].multiSelect;
  const send = (answers: Record<string, string[]>) =>
    invoke("answer", { id: p.id, decision: "allow", answers: Object.fromEntries(Object.entries(answers).map(([k, v]) => [k, v.join(", ")])) });
  const pick = (q: Question, label: string) => {
    if (single) return send({ [q.question]: [label] });
    const cur = picked[q.question] ?? [];
    const next = q.multiSelect ? (cur.includes(label) ? cur.filter((x) => x !== label) : [...cur, label]) : [label];
    setPicked({ ...picked, [q.question]: next });
  };
  const ready = qs.every((q) => (picked[q.question] ?? []).length > 0);
  return (
    <div className="card">
      <div className="card-head"><span className="chat">{p.chat}</span><span className="kind">Question</span></div>
      {qs.map((q) => (
        <div key={q.question}>
          <div className="ask">{q.question}</div>
          <div className="btns">
            {q.options.map((o) => (
              <button key={o.label} title={o.description}
                className={(picked[q.question] ?? []).includes(o.label) ? "btn primary" : "btn"}
                onClick={() => pick(q, o.label)}>{o.label}</button>
            ))}
          </div>
        </div>
      ))}
      <div className="btns">
        {!single && <button className="btn primary" disabled={!ready} onClick={() => send(picked)}>Send</button>}
        <button className="btn" onClick={() => invoke("answer", { id: p.id, decision: "terminal" })}>In terminal</button>
      </div>
    </div>
  );
}

function PermissionCard({ p }: { p: Pending }) {
  const act = (decision: string) => invoke("answer", { id: p.id, decision });
  return (
    <div className="card">
      <div className="card-head"><span className="chat">{p.chat}</span><span className="kind">{p.tool}</span></div>
      <div className="ask">Allow this?</div>
      <div className="code">{permDetail(p)}</div>
      <div className="btns">
        <button className="btn primary" onClick={() => act("allow")}>Allow</button>
        <button className="btn" onClick={() => act("deny")}>Deny</button>
        <button className="btn" onClick={() => act("terminal")}>In terminal</button>
      </div>
    </div>
  );
}

function useSnapshot(): Snapshot {
  const [snap, setSnap] = useState<Snapshot>(EMPTY);
  useEffect(() => {
    invoke<Snapshot>("get_state").then(setSnap).catch(() => {});
    const un = listen<Snapshot>("state", (e) => setSnap(e.payload));
    // Re-render every 30s so "ago" labels and the 24h cut-off stay current.
    const t = setInterval(() => invoke<Snapshot>("get_state").then(setSnap).catch(() => {}), 30000);
    return () => { un.then((f) => f()); clearInterval(t); };
  }, []);
  return snap;
}

export function Badge() {
  const { pending } = useSnapshot();
  return (
    <button className="badge" aria-label="Open Claude Code Island" onClick={() => invoke("expand")}>
      <span className="badge-dot" />{pending.length > 0 ? pending.length : ""}
    </button>
  );
}

export default function App() {
  const snap = useSnapshot();
  const [tab, setTab] = useState<Tab>("overview");
  const [speaking, setSpeaking] = useState(false);
  const [hooksOk, setHooksOk] = useState(true);
  const [note, setNote] = useState("");
  const root = useRef<HTMLDivElement>(null);

  // Re-check every 30s: something else can rewrite ~/.claude/settings.json and drop the hooks.
  useEffect(() => {
    const check = () => invoke<boolean>("hooks_installed").then(setHooksOk).catch(() => {});
    check();
    const t = setInterval(check, 30000);
    const un = listen<boolean>("hooks", (e) => setHooksOk(e.payload));
    return () => { clearInterval(t); un.then((f) => f()); };
  }, []);

  // Fit the window to the card so the empty area around it doesn't block clicks.
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      getCurrentWindow().setSize(new LogicalSize(380, Math.ceil(el.getBoundingClientRect().height))).catch(() => {});
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const { sessions, pending, usage } = snap;
  const text = summary(sessions);

  const speak = () => {
    const synth = window.speechSynthesis;
    if (!synth) return;
    if (speaking) { synth.cancel(); setSpeaking(false); return; }
    const u = new SpeechSynthesisUtterance(text);
    u.onend = () => setSpeaking(false);
    synth.speak(u);
    setSpeaking(true);
  };

  const install = () => invoke<string>("connect").then((n) => { setHooksOk(true); setNote(n); }).catch((e) => setNote(String(e)));

  const tabs: { id: Tab; label: string; count?: number }[] = [
    { id: "overview", label: "Overview" },
    { id: "perms", label: "Permissions", count: pending.length },
    { id: "chats", label: "Chats", count: sessions.length },
    { id: "usage", label: "Usage" },
  ];

  return (
    <div className="widget" ref={root}>
      <div className="head" data-tauri-drag-region>
        <div className="brand" data-tauri-drag-region>
          <span className="logo" /><b>Claude Code</b><span className="muted">{sessions.filter((s) => s.status !== "idle").length} active</span>
        </div>
        <button className="icon-btn" aria-label="Minimize to notch" onClick={() => invoke("minimize")}>
          <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true"><path d="M3 7h8" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" /></svg>
        </button>
      </div>

      <div className="tabs" role="tablist">
        {tabs.map((t) => (
          <button key={t.id} role="tab" aria-selected={tab === t.id} className={tab === t.id ? "tab on" : "tab"} onClick={() => setTab(t.id)}>
            {t.label}
            {!!t.count && <span className={t.id === "perms" ? "count hot" : "count"}>{t.count}</span>}
          </button>
        ))}
      </div>

      <div className="body">
        {!hooksOk && (
          <div className="banner">
            <span>Not connected to Claude Code yet.</span>
            <button className="btn primary" onClick={install}>Connect</button>
          </div>
        )}
        {note && <div className="note">{note}</div>}

        {tab === "overview" && (
          <div className="stack">
            <div className="summary">
              <div className="summary-head">
                <span className="eyebrow">Right now</span>
                <button className="btn small" onClick={speak} aria-label="Read the summary aloud">{speaking ? "Stop" : "Read aloud"}</button>
              </div>
              <p>{text}</p>
            </div>
            {sessions.map((s, i) => (
              <div className="agent" key={s.id}>
                <span className="num">{i + 1}</span>
                <span className="agent-title">{s.title}</span>
                <span className={`doing ${s.status}`}>{doing(s)}</span>
              </div>
            ))}
          </div>
        )}

        {tab === "perms" && (
          <div className="stack">
            {pending.map((p) => (p.kind === "question" ? <QuestionCard key={p.id} p={p} /> : <PermissionCard key={p.id} p={p} />))}
            {pending.length === 0 && <div className="empty">Nothing waiting on you.</div>}
          </div>
        )}

        {tab === "chats" && (
          <div className="stack">
            {sessions.map((s) => (
              <div className="chat-row" key={s.id}>
                <span className={`dot ${s.status}`} />
                <div className="chat-main"><b>{s.title}</b><small>{s.project} · {s.detail}</small></div>
                <div className="chat-side"><span className={`doing ${s.status}`}>{s.status}</span><small>{ago(s.last)}</small></div>
              </div>
            ))}
            {sessions.length === 0 && <div className="empty">No chats active in the last 24 hours.</div>}
          </div>
        )}

        {tab === "usage" && (
          <div className="usage">
            <Ring label="5-hour" w={usage.five_hour} weekly={false} />
            <Ring label="Weekly" w={usage.seven_day} weekly />
          </div>
        )}
      </div>
    </div>
  );
}
