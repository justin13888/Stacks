// An imports API holding one planned import, for the plan's tests.
// Test-only: no page imports it.

import type {
  ImportDetail,
  ImportItem,
  ImportPlan,
  ImportValues,
  TitleSummary,
} from "@/api/schemas";
import { json, makeSession, mockApi, renderApp } from "@/test/utils";

export const ID = "0190a8e0-0000-7000-8000-0000000000i1";
const BASE = `/imports/${ID}`;

export const title = (ref: string, name: string): TitleSummary => ({
  ref,
  title: name,
  kind: "show",
  category: "anime",
  year: 1998,
  genres: [],
});

export const values = (patch: Partial<ImportValues>): ImportValues => ({
  tags: [],
  ...patch,
});

export const plan = (patch: Partial<ImportPlan>): ImportPlan => ({
  effect: "added",
  file: values({}),
  result: values({}),
  fields: [],
  plays: 0,
  planned_at: "2026-10-20T12:00:09Z",
  refreshed: false,
  ...patch,
});

/** Five episodes in the library, twelve in the file. */
export const BEBOP: ImportItem = {
  row: 1,
  outcome: "matched",
  source: { title: "Cowboy Bebop", source_id: "mal:1", numbers: [] },
  title: title("anilist:show:1", "Cowboy Bebop"),
  confidence: 0.91,
  match_method: "title",
  plan: plan({
    effect: "changed",
    library: values({ status: "watching", episodes: 5, runs: 1 }),
    file: values({ status: "watching", score: 90, episodes: 12, runs: 1 }),
    result: values({ status: "watching", score: 90, episodes: 5, runs: 1 }),
    fields: [
      { field: "score", using: "file", conflict: false },
      { field: "episodes", using: "library", conflict: true },
    ],
  }),
  candidates: [
    {
      title: "anilist:show:1",
      name: "Cowboy Bebop",
      kind: "show",
      confidence: 0.91,
    },
    {
      title: "anilist:movie:5",
      name: "Cowboy Bebop: The Movie",
      kind: "movie",
      year: 2001,
      confidence: 0.7,
    },
  ],
};

export const EVA: ImportItem = {
  row: 2,
  outcome: "unmatched",
  source: {
    title: "Evangelion",
    source_id: "mal:30",
    kind: "show",
    numbers: [],
  },
  candidates: [
    {
      title: "anilist:show:30",
      name: "Neon Genesis Evangelion",
      kind: "show",
      confidence: 0.62,
      poster_url: "https://img.example.test/eva.jpg",
    },
  ],
};

export const BROKEN: ImportItem = {
  row: 3,
  outcome: "failed",
  source: { title: "Some obscure OVA", numbers: [] },
  error: "the file's status is not one Stacks knows",
  candidates: [],
};

export const TRASHED: ImportItem = {
  row: 4,
  outcome: "matched",
  source: { title: "Hellsing", numbers: [] },
  title: title("anilist:show:270", "Hellsing"),
  confidence: 1,
  match_method: "mal_link",
  plan: plan({
    effect: "left_in_trash",
    library: values({ status: "dropped" }),
    fields: [{ field: "trash", using: "library", conflict: true }],
  }),
  candidates: [],
};

/** An import with nothing left to do before it is adopted. */
export const READY: ImportDetail["readiness"] = {
  ready: true,
  undecided: [],
  same_title: [],
  unplaced: [],
  unacknowledged: 0,
};

export function detailOf(
  items: ImportItem[],
  patch: Partial<ImportDetail> = {},
): ImportDetail {
  const rows = (...outcomes: ImportItem["outcome"][]) =>
    items.filter((i) => outcomes.includes(i.outcome)).map((i) => i.row);
  const undecided = rows("unmatched", "failed");
  return {
    id: ID,
    source: "mal_xml",
    status: "planned",
    size: 1024,
    counts: {
      total: items.length,
      matched: rows("matched").length,
      applied: rows("applied").length,
      set_aside: rows("set_aside").length,
      unmatched: rows("unmatched").length,
      failed: rows("failed").length,
      pending_retry: 0,
    },
    created_at: "2026-10-20T12:00:00Z",
    readiness: {
      ...READY,
      ready: undecided.length === 0,
      undecided,
    },
    lists: [],
    items,
    ...patch,
  };
}

interface Sent {
  request: string;
  body: unknown;
}

/** An import; `answer` says what each decision about it leaves. */
export function openPlan(
  detail: ImportDetail,
  answer: (sent: Sent) => ImportDetail | Response = () => detail,
) {
  const sent: Sent[] = [];
  let current = detail;
  const api = mockApi(async (request) => {
    const path = new URL(request.url).pathname.replace(/^\/api\/v1/, "");
    if (request.method === "GET") {
      if (path === "/sessions/current") return json(makeSession());
      if (path === "/imports") return json({ items: [], next_cursor: null });
      if (path === BASE) return json(current);
      if (path === "/search") {
        return json({
          items: [title("anilist:show:2759", "Evangelion: 1.0")],
          degraded: [],
          unreadable: 0,
        });
      }
      return undefined;
    }
    if (!path.startsWith(BASE)) return undefined;
    const text = await request.text();
    const one = {
      request: `${request.method} ${path.slice(BASE.length)}`.trim(),
      body: text ? JSON.parse(text) : undefined,
    };
    sent.push(one);
    if (request.method === "DELETE") {
      current = { ...current, status: "discarded" };
      return new Response(null, { status: 204 });
    }
    const next = answer(one);
    if (next instanceof Response) return next;
    current = next;
    return json(next);
  });
  const { container } = renderApp(`/settings/import?import=${ID}`);
  return {
    api,
    sent,
    container,
    set: (next: ImportDetail) => {
      current = next;
    },
  };
}
