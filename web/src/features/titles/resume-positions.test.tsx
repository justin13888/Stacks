// Where a title can be resumed, on its page: what a linked Beam server said,
// and clearing it.

import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type { ResumePosition } from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import { fakeApi, makeTitle } from "@/test/fake-api";
import { renderApp } from "@/test/utils";

const SHOW = makeTitle({
  ref: "tmdb:show:1396",
  title: "Breaking Bad",
  category: "series",
});

function stopped(episode: number, minutes: number): ResumePosition {
  return {
    id: `0194214d-9b00-7c4e-9a6f-00000000000${episode}`,
    season: 1,
    episode,
    position_ms: minutes * 60_000,
    duration_ms: 48 * 60_000,
    changed_at: "2026-10-20T21:00:00Z",
  };
}

const PAGE = `/titles/${SHOW.ref}`;

describe("resume positions on the title page", () => {
  test("each episode in progress says what is left, and clears", async () => {
    // In progress on a Beam server, and not in the library.
    const fake = fakeApi({
      titles: [SHOW],
      positions: { [SHOW.ref]: [stopped(1, 25), stopped(2, 8)] },
    });
    const user = userEvent.setup();
    const { container } = renderApp(PAGE);
    const section = await screen.findByRole("region", { name: "In progress" });
    const texts = () =>
      within(section)
        .getAllByRole("listitem")
        .map((item) => item.textContent);
    expect(texts()).toEqual([
      expect.stringMatching(/^S1E1 · 23 min left/),
      expect.stringMatching(/^S1E2 · 40 min left/),
    ]);
    await expectNoSeriousA11yViolations(container);

    for (const [episode, left] of [
      ["S1E1", 1],
      ["S1E2", 0],
    ] as const) {
      await user.click(
        within(section).getByRole("button", {
          name: `Clear the position of ${episode}`,
        }),
      );
      await waitFor(() =>
        expect(screen.queryAllByText(/min left/)).toHaveLength(left),
      );
    }
    expect(screen.queryByRole("region", { name: "In progress" })).toBeNull();
    expect(fake.writesTo("/resume-positions/")).toHaveLength(2);
  });

  test("a failure to clear is reported and keeps the position", async () => {
    fakeApi({
      titles: [SHOW],
      positions: { [SHOW.ref]: [stopped(1, 25)] },
      refuse: (method) => method === "DELETE",
    });
    const user = userEvent.setup();
    renderApp(PAGE);
    await user.click(
      await screen.findByRole("button", {
        name: "Clear the position of S1E1",
      }),
    );
    expect(await screen.findByRole("status")).toBeInTheDocument();
    expect(screen.getByText(/23 min left/)).toBeInTheDocument();
  });

  test("without a position, or when they cannot be read, the page is whole", async () => {
    fakeApi({
      titles: [SHOW],
      refuse: (_method, path) => path.endsWith("/resume-positions"),
    });
    renderApp(PAGE);
    await screen.findByRole("heading", { level: 1, name: "Breaking Bad" });
    expect(screen.queryByRole("region", { name: "In progress" })).toBeNull();
  });
});
