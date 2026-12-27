// What a MyDramaList import asks for many rows at once, in the real app: what
// its own lists become, and the titles completed with nothing watched.

import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type { ImportDetail, ImportItem } from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import { detailOf, openPlan, plan, title, values } from "@/test/plan-server";

const row = (name: string) =>
  screen.findByRole("listitem", { name }, { timeout: 5000 });

const HARBOUR: ImportItem = {
  row: 1,
  outcome: "matched",
  source: { title: "Quiet Harbour", numbers: [16, 17], country: "KR" },
  title: title("tmdb:show:1", "Quiet Harbour"),
  match_method: "earlier_import",
  episode_note: "none_watched",
  plan: plan({ result: values({ status: "completed", runs: 1 }) }),
  candidates: [],
};

const KITE: ImportItem = {
  row: 2,
  outcome: "matched",
  source: { title: "The Kite", numbers: [18], list: "not_interested" },
  title: title("tmdb:show:2", "The Kite"),
  candidates: [],
};

const TIDE: ImportItem = {
  row: 3,
  outcome: "matched",
  source: { title: "Slow Tide 2", numbers: [19], watched: 12 },
  title: title("tmdb:show:3", "Slow Tide"),
  episode_note: "later_season",
  plan: plan({}),
  candidates: [],
};

function mdl(items: ImportItem[], choice?: "blocklist"): ImportDetail {
  const base = detailOf(items, { source: "mdl_paste" });
  return {
    ...base,
    readiness: {
      ...base.readiness,
      ready: !!choice,
      unplaced: choice ? [] : ["not_interested"],
    },
    lists: [{ list: "not_interested", rows: [2], choice }],
  };
}

describe("a MyDramaList import", () => {
  test("asks once what each of its own lists becomes", async () => {
    const blocked: ImportItem = {
      ...KITE,
      plan: plan({
        effect: "blocklisted",
        fields: [{ field: "blocklist", using: "file", conflict: true }],
      }),
    };
    const { container, sent } = openPlan(mdl([HARBOUR, KITE]), () =>
      mdl([HARBOUR, blocked], "blocklist"),
    );
    expect(await row("The Kite")).toHaveTextContent(
      "On your Not Interested list: choose what that list becomes",
    );
    const adopt = screen.getByRole("region", { name: "Adopt this import" });
    expect(adopt).toHaveTextContent("1 list to choose for");
    const lists = screen.getByRole("region", { name: "Lists with no status" });
    expect(lists).toHaveTextContent("Not Interested: 1 title becomes");
    await expectNoSeriousA11yViolations(container);
    await userEvent.click(
      within(lists).getByRole("button", { name: "Add to blocklist" }),
    );
    await waitFor(async () =>
      expect(await row("The Kite")).toHaveTextContent("Goes on your blocklist"),
    );
    expect(sent.map((s) => s.body)).toEqual([
      { action: "place_list", list: "not_interested", choice: "blocklist" },
    ]);
    expect(
      within(lists).getByRole("button", { name: "Add to blocklist" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByRole("button", { name: "Blocklist, library: Leave it off" }),
    ).toBeEnabled();
    expect(
      within(adopt).getByRole("button", { name: "Adopt import" }),
    ).toBeEnabled();
  });

  test("marks what was completed with nothing watched, at once or by row", async () => {
    const marked: ImportItem = { ...HARBOUR, episode_note: "marked_watched" };
    const { sent } = openPlan(detailOf([HARBOUR]), ({ body }) =>
      detailOf([(body as { watched: boolean }).watched ? marked : HARBOUR]),
    );
    const harbour = await row("Quiet Harbour");
    // The numbers the list gives it, both of them.
    expect(harbour).toHaveTextContent("Rows 16 and 17: “Quiet Harbour”");
    expect(harbour).toHaveTextContent("counts no episodes watched");
    const press = async (name: string) =>
      userEvent.click(await screen.findByRole("button", { name }));
    await press("Mark all 1 watched");
    await press("Undo for 1");
    await press("Mark Quiet Harbour watched");
    await press("Don't mark Quiet Harbour watched");
    await waitFor(() =>
      expect(sent.map((s) => s.body)).toEqual([
        { action: "mark_watched", watched: true },
        { action: "mark_watched", watched: false },
        { action: "mark_watched", rows: [1], watched: true },
        { action: "mark_watched", rows: [1], watched: false },
      ]),
    );
  });

  test("says a later season's episodes are not logged, unless it is none", async () => {
    const first: ImportItem = { ...TIDE, episode_note: "first_season" };
    const { sent } = openPlan(detailOf([TIDE]), ({ body }) =>
      detailOf([(body as { first: boolean }).first ? first : TIDE]),
    );
    const tide = await row("Slow Tide 2");
    expect(tide).toHaveTextContent("looks like a later season");
    expect(tide).toHaveTextContent(
      "The 12 episodes the file counts as watched won't be logged as season 1's",
    );
    const press = async (name: string) =>
      userEvent.click(await screen.findByRole("button", { name }));
    await press("Take Slow Tide 2 as the first season");
    await press("Don't take Slow Tide 2 as the first season");
    await waitFor(() =>
      expect(sent.map((s) => s.body)).toEqual([
        { action: "first_season", rows: [3], first: true },
        { action: "first_season", rows: [3], first: false },
      ]),
    );
  });
});
