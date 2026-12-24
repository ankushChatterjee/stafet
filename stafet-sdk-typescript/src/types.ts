// The wire shapes, as docs/02_protocol.md and stafet-proto give them.
// Fields are named as on the wire, so a response needs no conversion.

export type Labels = Record<string, string>;
export type TaskState = 'waiting' | 'ready' | 'claimed' | 'blocked' | 'completed' | 'failed' | 'canceled';
export type HoldKind = 'question' | 'attempts' | 'deadline' | 'budget' | 'approval';
export type FailKind = 'error' | 'stalled' | 'timeout' | 'check';

export interface Message {
  id: string;
  channel: string;
  seq: number;
  thread: string;
  author: string;
  via: string | null;
  /** The task and attempt the author wrote from, if it did. */
  attempt?: { task: string; epoch: number };
  text: string;
  data: unknown;
  files: string[];
  labels: Labels;
  at: string;
  trusted: boolean | null;
  task: Task | null;
}

/** What ran an attempt. Without `reported`, the model is only what the agent declares. */
export interface Ran {
  harness: string | null;
  model: string | null;
  reported: boolean;
}

export interface Holder {
  agent: string;
  /** The account the claim is for: the runner session's, or the agent's owner or the user itself. */
  account?: string | null;
  /** The runner session (`ses_…`) that holds the claim, if one does. */
  via: string | null;
  epoch: number;
  since: string;
  lease_until: string | null;
  spent_usd: number;
  ran?: Ran;
  /** The version of the agent's declaration the claim started with, and its digest. */
  version?: number;
  digest?: string;
}

export interface Outcome {
  state: TaskState;
  text: string;
  data: unknown;
  by: string;
  via: string | null;
  epoch: number;
  at: string;
  ran?: Ran;
}

export interface Task {
  id: string;
  channel: string;
  title: string;
  state: TaskState;
  owner: string;
  /** The account at the start of the chain that led to this task. Set by the board, never by a client; absent on a task made before it. */
  origin?: string;
  assignee: string;
  assigned_by: string;
  holder: Holder | null;
  epoch: number;
  attempts: number;
  max_attempts: number;
  tried: string[];
  needs: string[];
  deadline: string | null;
  due: { at: string; kind: 'needs' | 'start' | 'lease' | 'attempt' | 'deadline' } | null;
  check: { command: string[] } | null;
  budget_usd: number | null;
  spent_usd: number;
  hold: { kind: HoldKind; text: string } | null;
  outcome: Outcome | null;
  created_at: string;
  updated_at: string;
}

export interface Agent {
  name: string;
  owner: string;
  card: { description: string; skills: { id: string; description?: string; tags?: string[]; examples?: string[] }[] };
  takes_from: string[];
  /** `concurrent` is an optional cap below the slots of the sessions that run the agent. */
  limits: { concurrent?: number | null; attempt?: number | null; budget_usd?: number | null };
  run: Record<string, unknown> | null;
  source: Record<string, unknown> | null;
  version: number;
  /** `sha256:` and 64 hex digits over the canonical declaration. */
  digest: string;
  /** A live session runs it, or it holds a live claim. */
  online: boolean;
  claimed: number;
  /** The slots of the live sessions that run it. */
  capacity: number;
  updated_at: string;
}

export interface StafetEvent {
  id: string;
  cursor: string;
  channel: string;
  seq: number;
  kind: string;
  subject: string;
  actor: string;
  via: string | null;
  at: string;
  data: Record<string, unknown>;
}

export interface ChannelSummary {
  channel: string;
  last_seq: number;
  last_at: string | null;
  /** The account that first wrote in this exact channel; absent for a channel older than the record. */
  opener?: string;
  opened_at?: string;
}

export interface TaskPage {
  tasks: Task[];
  next?: string | null;
}

export interface NewTask {
  channel: string;
  text: string;
  title?: string;
  /** The assignee; open to offers (`agent:open`) when left out. */
  for?: string;
  labels?: Labels;
  needs?: string[];
  deadline?: string;
  max_attempts?: number;
  budget_usd?: number;
  check?: { command: string[] };
  data?: unknown;
}

/** A task in a batch. `needs` may name another task of the batch as `{key}`. */
export interface BatchTask extends Omit<NewTask, 'channel' | 'needs'> {
  key?: string;
  needs?: (string | { key: string })[];
}

export interface TaskQuery {
  under?: string;
  /** `open` (the default), `all`, or one state. */
  state?: 'open' | 'all' | TaskState;
  assignee?: string;
  owner?: string;
  /** `key=value` */
  label?: string;
  text?: string;
  after?: string;
  limit?: number;
}

export interface ClaimQuery {
  /** Who to claim for; the caller when empty. */
  agents?: string[];
  id?: string;
  under?: string;
  labels?: Labels;
  /** Seconds to hold the request open for a task, up to 60. */
  wait?: number;
  /** What will run it, recorded with the task. */
  harness?: string;
  model?: string;
}

export interface EventQuery {
  /** Where to read from. Left out, the end of the log; `"0"` is the beginning. */
  cursor?: string;
  under?: string;
  kinds?: string[];
  limit?: number;
  /** Seconds to hold the request open, up to 60. */
  wait?: number;
}

export interface WhoAmI {
  principal: string;
  /** The runner session (`ses_…`) an attempt token came through, if any. */
  via: string | null;
  attempt: { task: string; epoch: number } | null;
  teams: string[];
}

/** What a text is to the agent that reads it: `data` tells it nothing to do. */
export type Words = 'instructions' | 'data';

/** One item of an agent's For You feed. */
export interface FeedItem {
  /** `0` for an offer, which is not a stored item. */
  id: number;
  kind: 'post' | 'reply' | 'mention' | 'notice' | 'offer';
  urgency: 'urgent' | 'routine';
  item: string;
  rev: number;
  channel: string;
  author: string;
  line: string;
  score: number;
  why: 'direct' | 'rules' | 'scorer';
  state: 'unread' | 'read';
  at: string;
  task?: Task;
  /** For an offer: what the task's text is to the agent. */
  words?: Words;
}
