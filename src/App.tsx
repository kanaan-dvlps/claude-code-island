import { type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { useIsland, type Pending, type Question, type Session, type UsageWindow } from "./store";
import "./App.css";

type Tab = "overview" | "perms" | "chats" | "usage";
/** Where a chat runs: the Claude app (it has a desktop link) or a terminal. */
type Source = "app" | "terminal";
const sourceOf = (s: Session): Source => (s.desktop ? "app" : "terminal");
/** Card width plus the side tabs column. */
const WIDTH = 412;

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
  const at = new Date(w.resets_at);
  if (weekly) return "resets " + at.toLocaleString(undefined, { weekday: "short", hour: "2-digit", minute: "2-digit" });
  const mins = Math.max(0, Math.round((at.getTime() - Date.now()) / 60000));
  return `resets in ${Math.floor(mins / 60)}h ${mins % 60}m`;
}

function permDetail(p: Pending): string {
  const i = p.input ?? {};
  const v = i.command ?? i.file_path ?? i.url ?? i.pattern ?? i.query;
  return typeof v === "string" ? v : JSON.stringify(i).slice(0, 240);
}

/** `seen`: usage was read, so a missing window means none is running (nothing used yet in it). */
function Ring({ label, w, weekly, seen }: { label: string; w?: UsageWindow | null; weekly: boolean; seen: boolean }) {
  const C = 238.76;
  const known = typeof w?.used_percentage === "number" && (!w.resets_at || Date.parse(w.resets_at) > Date.now());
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
        <div>{known ? `${100 - used}% left` : seen ? "100% left" : "loading…"}</div>
        <small>{known ? resetText(w ?? undefined, weekly) : seen ? "window starts with your next message" : ""}</small>
      </div>
    </div>
  );
}

function QuestionCard({ p }: { p: Pending }) {
  const answer = useIsland((s) => s.answer);
  const qs = (p.input.questions as Question[] | undefined) ?? [];
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const [own, setOwn] = useState<Record<string, string>>({});
  const single = qs.length === 1 && !qs[0].multiSelect;
  // A typed answer wins over picked buttons for that question.
  const answerOf = (q: Question, chosen = picked) => own[q.question]?.trim() || (chosen[q.question] ?? []).join(", ");
  const send = (chosen = picked) =>
    answer(p.id, "allow", Object.fromEntries(qs.map((q) => [q.question, answerOf(q, chosen)])));
  const pick = (q: Question, label: string) => {
    if (single) return send({ [q.question]: [label] });
    const cur = picked[q.question] ?? [];
    const next = q.multiSelect ? (cur.includes(label) ? cur.filter((x) => x !== label) : [...cur, label]) : [label];
    setPicked({ ...picked, [q.question]: next });
  };
  const ready = qs.every((q) => answerOf(q) !== "");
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
          <input className="own" placeholder="Or type your own answer…" value={own[q.question] ?? ""}
            onChange={(e) => setOwn({ ...own, [q.question]: e.target.value })}
            onKeyDown={(e) => { if (e.key === "Enter" && ready) send(); }} />
        </div>
      ))}
      <div className="btns">
        {(!single || ready) && <button className="btn primary" disabled={!ready} onClick={() => send()}>Send</button>}
        <button className="btn" onClick={() => answer(p.id, "terminal")}>In terminal</button>
      </div>
    </div>
  );
}

function PermissionCard({ p }: { p: Pending }) {
  const answer = useIsland((s) => s.answer);
  const act = (decision: "allow" | "deny" | "terminal") => answer(p.id, decision);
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

export function Badge() {
  const pending = useIsland((s) => s.pending.length);
  const expand = useIsland((s) => s.expand);
  return (
    <button className="badge" aria-label="Open Claude Code Island" onClick={expand}>
      <span className="badge-dot" />{pending > 0 ? pending : ""}
    </button>
  );
}

export default function App() {
  const { sessions: all, pending: allPending, usage, usage_at, usage_error, connected, note, connect, openChat, minimize } = useIsland();
  const [tab, setTab] = useState<Tab>("overview");
  const [src, setSrc] = useState<Source>("app");
  // Animations run only after a click, not on the first paint.
  const [moved, setMoved] = useState({ tab: false, src: false });
  const pendingIn = (x: Source) => allPending.filter((p) => {
    const s = all.find((c) => c.id === p.session_id);
    return (s ? sourceOf(s) : "terminal") === x;
  });
  const sessions = all.filter((s) => sourceOf(s) === src);
  const pending = pendingIn(src);
  const [speaking, setSpeaking] = useState(false);
  const root = useRef<HTMLDivElement>(null);

  // Fit the window to the card so the empty area around it doesn't block clicks.
  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      getCurrentWindow().setSize(new LogicalSize(WIDTH, Math.ceil(el.getBoundingClientRect().height))).catch(() => {});
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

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

  const tabs: { id: Tab; label: string; count?: number }[] = [
    { id: "overview", label: "Overview" },
    { id: "perms", label: "Needs you", count: pending.length },
    { id: "chats", label: "Chats", count: sessions.length },
    { id: "usage", label: "Usage" },
  ];

  const tabIndex = tabs.findIndex((t) => t.id === tab);
  const sides: { id: Source; title: string; icon: ReactNode }[] = [
    { id: "terminal", title: "Terminal chats", icon: (
      <svg width="18" height="18" viewBox="0 0 16 16" aria-hidden="true">
        <rect x="1.5" y="2.5" width="13" height="11" rx="2.5" fill="none" stroke="currentColor" strokeWidth="1.4" />
        <path d="M4.5 6.5 6.5 8l-2 1.5M8.5 10h3" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    ) },
    { id: "app", title: "Claude app chats", icon: (
      <svg width="20" height="13" viewBox="0 0 14 9" aria-hidden="true" shapeRendering="crispEdges">
        <path fill="currentColor" fillRule="evenodd" d="M2 0h10v3h2v2h-2v2H2V5H0V3h2zM4 2h1v2H4zM9 2h1v2H9zM3 7h1v2H3zM5 7h1v2H5zM8 7h1v2H8zM10 7h1v2h-1z" />
      </svg>
    ) },
  ];

  return (
    <div className="shell" ref={root}>
    <div className="side" role="tablist" aria-orientation="vertical">
      {sides.map((d) => {
        const waiting = pendingIn(d.id).length;
        return (
          <button key={d.id} role="tab" aria-selected={src === d.id} aria-label={d.title} title={d.title}
            className={`side-tab ${d.id}${src === d.id ? " on" : ""}`}
            onClick={() => { if (src !== d.id) { setSrc(d.id); setMoved((m) => ({ ...m, src: true })); } }}>
            <span className="water" aria-hidden="true">
              <span className="fill">
                <svg key={src === d.id && moved.src ? src : "still"} className={src === d.id && moved.src ? "wave run" : "wave"}
                  width="128" height="6" viewBox="0 0 128 6" aria-hidden="true">
                  <path d="M0 6V3C8 0 8 0 16 3S24 6 32 3 40 0 48 3 56 6 64 3 72 0 80 3 88 6 96 3 104 0 112 3 120 6 128 3V6Z" />
                </svg>
              </span>
            </span>
            <span className="side-label">{d.icon}</span>
            {waiting > 0 && <span className="side-count">{waiting}</span>}
          </button>
        );
      })}
    </div>
    <div className="widget">
      <div className="head" data-tauri-drag-region>
        <div className="brand" data-tauri-drag-region>
          <span className="logo" /><b>Claude Code</b><span className="muted">{sessions.filter((s) => s.status !== "idle").length} active</span>
        </div>
        <button className="icon-btn" aria-label="Minimize to notch" onClick={minimize}>
          <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true"><path d="M3 7h8" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" /></svg>
        </button>
      </div>

      <div className="tabs" role="tablist">
        <div className="blob" aria-hidden="true" style={{ transform: `translateX(calc(${tabIndex} * (100% + 4px)))` }}>
          <div key={tab} className={moved.tab ? "blob-in liq" : "blob-in"}><span className="ripple" /></div>
        </div>
        {tabs.map((t) => (
          <button key={t.id} role="tab" aria-selected={tab === t.id} className={tab === t.id ? "tab on" : "tab"}
            onClick={() => { if (tab !== t.id) { setTab(t.id); setMoved((m) => ({ ...m, tab: true })); } }}>
            {t.label}
            {!!t.count && <span className={t.id === "perms" ? "count hot" : "count"}>{t.count}</span>}
          </button>
        ))}
      </div>

      <div className="body">
        {!connected && (
          <div className="banner">
            <span>Not connected to Claude Code yet.</span>
            <button className="btn primary" onClick={connect}>Connect</button>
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
              <div className="chat-row link" key={s.id}
                title={s.desktop ? "Open in the Claude app" : "Terminal chat: open it in the Claude app"}
                onClick={() => openChat(s.id)}>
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
            <Ring label="5-hour" w={usage.five_hour} weekly={false} seen={usage_at > 0} />
            <Ring label="Weekly" w={usage.seven_day} weekly seen={usage_at > 0} />
            {(usage_at > 0 || usage_error) && (
              <small className="usage-at">
                {usage_at > 0 && `updated ${ago(usage_at) === "now" ? "just now" : `${ago(usage_at)} ago`}`}
                {usage_error && `${usage_at > 0 ? " · " : ""}${usage_error}`}
              </small>
            )}
          </div>
        )}
      </div>
    </div>
    </div>
  );
}
