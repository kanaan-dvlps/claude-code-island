import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Status = "working" | "waiting" | "idle";
export interface Session { id: string; title: string; project: string; status: Status; detail: string; last: number; desktop: string | null }
export interface Question { question: string; header?: string; multiSelect?: boolean; options: { label: string; description?: string }[] }
export interface Pending { id: number; session_id: string; chat: string; kind: "permission" | "question"; tool: string; input: Record<string, unknown>; created: number }
/** resets_at: an ISO time from the usage endpoint. */
export interface UsageWindow { used_percentage?: number; resets_at?: string }
export interface Snapshot { sessions: Session[]; pending: Pending[]; usage: { five_hour?: UsageWindow | null; seven_day?: UsageWindow | null }; usage_at: number; usage_error: string }

/**
 * This window's mirror of the one store in the Rust process. The Rust side pushes every change
 * ("state", "hooks" events); actions go back through invoke and come home as the next push.
 */
interface Island extends Snapshot {
  connected: boolean;
  note: string;
  /** Bumped every 30s so "2m ago" labels and the 24h cut-off re-render. */
  now: number;
  answer: (id: number, decision: "allow" | "deny" | "terminal", answers?: Record<string, string>) => void;
  connect: () => void;
  openChat: (id: string) => void;
  minimize: () => void;
  expand: () => void;
}

export const useIsland = create<Island>()((set) => ({
  sessions: [],
  pending: [],
  usage: {},
  usage_at: 0,
  usage_error: "",
  connected: true,
  note: "",
  now: Date.now(),
  answer: (id, decision, answers) => { invoke("answer", { id, decision, answers }).catch(() => {}); },
  connect: () => {
    invoke("connect").then(() => set({ note: "" })).catch((e) => set({ note: String(e) }));
  },
  openChat: (id) => { invoke("open_chat", { id }).catch(() => {}); },
  minimize: () => { invoke("minimize").catch(() => {}); },
  expand: () => { invoke("expand").catch(() => {}); },
}));

/** Starts the mirror once per window (each window is its own JS runtime). Lives as long as the window. */
export function startIsland() {
  const pull = () => invoke<Snapshot>("get_state").then((s) => useIsland.setState(s)).catch(() => {});
  // hooks_installed also re-syncs the tray label; something else may rewrite ~/.claude/settings.json.
  const check = () => invoke<boolean>("hooks_installed").then((connected) => useIsland.setState({ connected })).catch(() => {});
  listen<Snapshot>("state", (e) => useIsland.setState(e.payload));
  listen<boolean>("hooks", (e) => useIsland.setState({ connected: e.payload }));
  pull();
  check();
  setInterval(() => { useIsland.setState({ now: Date.now() }); pull(); check(); }, 30000);
}
