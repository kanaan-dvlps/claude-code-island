import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Status = "working" | "waiting" | "idle";
export interface Session { id: string; title: string; project: string; status: Status; detail: string; last: number; desktop: string | null; account: string; remote: "" | "web" | "cloud" }
export interface Question { question: string; header?: string; multiSelect?: boolean; options: { label: string; description?: string }[] }
export interface Pending { id: number; session_id: string; chat: string; kind: "permission" | "question"; tool: string; input: Record<string, unknown>; created: number }
/** resets_at: an ISO time from the usage endpoint. */
export interface UsageWindow { used_percentage?: number; resets_at?: string }
/** A Claude account. signed_in: logged in to Claude Code here (else only seen in the Claude app, no usage). */
export interface Account {
  id: string; name: string; email: string; signed_in: boolean;
  usage: { five_hour?: UsageWindow | null; seven_day?: UsageWindow | null } | null; usage_at: number; usage_error: string;
  /** The account's claude.ai session in the widget (for web chats). */
  web: { signed_in: boolean; email: string; error: string; at: number };
  cloud_error: string;
}
export interface Snapshot { sessions: Session[]; pending: Pending[]; accounts: Account[] }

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
  /** Makes a folder for another login; resolves to the command that logs in there. */
  addAccount: (name: string) => Promise<string>;
  /** Opens the account's claude.ai window to sign in. */
  webSignin: (account: string) => void;
  minimize: () => void;
  expand: () => void;
}

export const useIsland = create<Island>()((set) => ({
  sessions: [],
  pending: [],
  accounts: [],
  connected: true,
  note: "",
  now: Date.now(),
  answer: (id, decision, answers) => { invoke("answer", { id, decision, answers }).catch(() => {}); },
  connect: () => {
    invoke("connect").then(() => set({ note: "" })).catch((e) => set({ note: String(e) }));
  },
  openChat: (id) => { invoke("open_chat", { id }).catch(() => {}); },
  addAccount: (name) => invoke<string>("add_account", { name }),
  webSignin: (account) => { invoke("web_signin", { account }).catch(() => {}); },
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
