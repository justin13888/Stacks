// What the page says while an import is unfinished: what it waits for, its
// pace, and about how long is left.

import { screen } from "@testing-library/react";
import { describe, expect, test } from "vitest";
import type { ImportDetail } from "@/api/schemas";
import { formatTime } from "@/lib/format";
import { json, makeSession, mockApi, renderApp } from "@/test/utils";

const ID = "0190a8e0-0000-7000-8000-0000000000i1";
const UNTIL = "2026-10-20T21:04:00Z";

function show(patch: Partial<ImportDetail>) {
  const detail: ImportDetail = {
    id: ID,
    source: "mal_xml",
    status: "running",
    size: 1024,
    counts: {
      total: 900,
      matched: 100,
      applied: 0,
      set_aside: 0,
      unmatched: 0,
      failed: 0,
      pending_retry: 800,
    },
    created_at: "2026-10-20T20:00:00Z",
    readiness: {
      ready: true,
      undecided: [],
      same_title: [],
      unacknowledged: 0,
    },
    items: [],
    ...patch,
  };
  mockApi((request) => {
    const path = new URL(request.url).pathname.replace(/^\/api\/v1/, "");
    if (path === "/sessions/current") return json(makeSession());
    if (path === "/imports") return json({ items: [], next_cursor: null });
    if (path === `/imports/${ID}`) return json(detail);
    return undefined;
  });
  renderApp(`/settings/import?import=${ID}`);
  return screen.findByText("100 of 900 rows read", undefined, {
    timeout: 5000,
  });
}

describe("an unfinished import", () => {
  test("names the limit it waits for, until when, the pace and time left", async () => {
    await show({
      status: "pending",
      error: "800 rows are waiting",
      progress: {
        waiting: { provider: "anilist", until: UNTIL },
        rows_per_minute: 9.2,
        seconds_left: 5220,
      },
    });
    expect(
      screen.getByText(
        `Waiting for AniList's limit, continues at ${formatTime(UNTIL)}`,
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText("About 9 rows a minute, roughly 1h 27m left"),
    ).toBeInTheDocument();
    // The limit says it better.
    expect(screen.queryByText("800 rows are waiting")).not.toBeInTheDocument();
  });

  test("gives its own reason when no limit holds it back", async () => {
    await show({
      status: "pending",
      error: "800 rows are waiting: the metadata provider is unavailable",
      progress: { waiting: null, rows_per_minute: 0.3, seconds_left: 30 },
    });
    expect(screen.getByText(/provider is unavailable/)).toBeInTheDocument();
    expect(
      screen.getByText("About one row every few minutes, roughly 1 min left"),
    ).toBeInTheDocument();
  });

  test("says nothing more while it simply runs", async () => {
    await show({ progress: { waiting: null } });
    expect(screen.queryByText(/Waiting for|About/)).not.toBeInTheDocument();
  });
});
