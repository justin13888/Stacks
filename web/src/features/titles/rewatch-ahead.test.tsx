// The server dates a run it finishes by the UTC day, which can be tomorrow
// here. A rewatch started before that day arrives sends no date the server
// would refuse, at any precision.

import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { fakeApi, makeTitle } from "@/test/fake-api";
import { renderApp } from "@/test/utils";

const SHOW = makeTitle({
  ref: "tmdb:show:1396",
  title: "Breaking Bad",
  kind: "show",
  category: "series",
});

afterEach(() => {
  vi.useRealTimers();
});

test.each([
  // The finish is in the next year: every precision names an earlier date.
  ["Day", new Date(2025, 11, 31, 20), "2026-01-01", {}],
  ["Month", new Date(2025, 11, 31, 20), "2026-01-01", {}],
  ["Year", new Date(2025, 11, 31, 20), "2026-01-01", {}],
  // In the next month, the year is still one the server accepts.
  ["Month", new Date(2025, 5, 30, 20), "2025-07-01", {}],
  [
    "Year",
    new Date(2025, 5, 30, 20),
    "2025-07-01",
    { started: { date: "2025-01-01", precision: "year" } },
  ],
])(
  "a rewatch by %s at %s, after a run finished on %s",
  async (precision, now, finished, body) => {
    vi.useFakeTimers({ toFake: ["Date"], now });
    const completed = { date: finished, precision: "day" } as const;
    const fake = fakeApi({
      titles: [SHOW],
      entries: {
        [SHOW.ref]: {
          status: "completed",
          runs: [{ number: 1, started: null, completed }],
        },
      },
    });
    const user = userEvent.setup();
    renderApp(`/titles/${SHOW.ref}`);

    await user.click(
      await screen.findByRole("button", { name: "Start a rewatch" }),
    );
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("radio", { name: precision }));
    await user.click(
      within(dialog).getByRole("button", { name: /^Start rewatch/ }),
    );

    await screen.findByText("Rewatch started (run 2)");
    expect(fake.writesTo("/library/")).toEqual([
      { method: "POST", path: `/library/${SHOW.ref}/runs`, body },
    ]);
  },
);
