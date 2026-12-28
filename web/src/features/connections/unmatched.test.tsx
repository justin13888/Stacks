// What was watched in Beam and matches no title exactly, under Connections in
// Settings: picking the title and the episode, and dismissing it.

import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type { UnmatchedTitle } from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import { title } from "@/test/plan-server";
import { json, makeSession, mockApi, problem, renderApp } from "@/test/utils";
import { episodesOf } from "./unmatched-list";

function unmatched(over: Partial<UnmatchedTitle> = {}): UnmatchedTitle {
  return {
    id: "u1",
    name: "Attack on Titan",
    ids: { tmdb: 1429 },
    season: 3,
    episodes: [13, 14],
    servers: ["Attic", "Den"],
    reason: "several_matches",
    since: "2026-12-01T00:00:00Z",
    ...over,
  };
}

/** Settings with `items` to decide; `refusal` answers a decision instead. */
async function openUnmatched(items: UnmatchedTitle[], refusal?: Response) {
  const decided: [string, unknown?][] = [];
  mockApi(async (request) => {
    const { pathname, searchParams } = new URL(request.url);
    const path = pathname.replace("/api/v1", "");
    switch (`${request.method} ${path}`) {
      case "GET /sessions/current":
        return json(makeSession());
      case "GET /connections":
        return json({ items: [], next_cursor: null });
      case "GET /connections/unmatched": {
        const from = Number(searchParams.get("cursor") ?? 0);
        const more = from + 2 < items.length;
        return json({
          items: items.slice(from, from + 2),
          next_cursor: more ? String(from + 2) : null,
        });
      }
      case "GET /titles":
      case "GET /search":
        return json({
          items: [
            title("anilist:show:104578", "Attack on Titan Part 2"),
            title("tmdb:show:1429", "Attack on Titan"),
          ],
          next_cursor: null,
          degraded: [],
        });
    }
    const id = path.match(/^\/connections\/unmatched\/(\w+)/)?.[1];
    if (!id) return undefined;
    const decision = `${request.method} ${id}`;
    decided.push(
      request.method === "POST" ? [decision, await request.json()] : [decision],
    );
    if (refusal) return refusal;
    items.splice(
      items.findIndex((item) => item.id === id),
      1,
    );
    return new Response(null, { status: 204 });
  });
  const { container } = renderApp("/settings");
  const section = await screen.findByRole("region", { name: "Connections" });
  return { container, section, decided };
}

async function pick(section: HTMLElement, name: string, option: string) {
  await userEvent.click(
    await within(section).findByRole("button", {
      name: `Choose the title for ${name}`,
    }),
  );
  const dialog = await screen.findByRole("dialog", {
    name: `What is ${name}?`,
  });
  const field = within(dialog).getByRole("combobox");
  if (!(field as HTMLInputElement).value) await userEvent.type(field, "attack");
  await userEvent.click(
    await within(dialog).findByRole("option", {
      name: new RegExp(`^${option}`),
    }),
  );
  return dialog;
}

describe("unmatched titles", () => {
  test("names each with its episodes, servers and reason", async () => {
    const { container, section } = await openUnmatched([
      unmatched(),
      unmatched({
        id: "u2",
        name: null,
        ids: { imdb: "tt0000009" },
        season: null,
        episodes: [],
        reason: "no_match",
      }),
      unmatched({ id: "u3", name: "Fruits Basket" }),
    ]);
    const list = await within(section).findByRole("list", {
      name: "Unmatched",
    });
    const [show, movie] = within(list).getAllByRole("listitem");
    expect(show).toHaveTextContent("Attack on Titan");
    expect(show).toHaveTextContent("Season 3, episodes 13–14");
    expect(show).toHaveTextContent("More than one title fits it.");
    expect(show).toHaveTextContent("From Attic, Den");
    expect(movie).toHaveTextContent("Movie tt0000009 on IMDb");
    await expectNoSeriousA11yViolations(container);
    await userEvent.click(
      within(section).getByRole("button", { name: "Load more" }),
    );
    await within(list).findByText("Fruits Basket");
  });

  test("picks an AniList entry, which has one season", async () => {
    const { section, decided } = await openUnmatched([unmatched()]);
    const dialog = await pick(
      section,
      "Attack on Titan",
      "Attack on Titan Part 2",
    );
    expect(within(dialog).getByLabelText("Season")).toBeDisabled();
    const episode = within(dialog).getByLabelText("Episode");
    expect(episode).toHaveValue(13);
    await userEvent.clear(episode);
    await userEvent.type(episode, "1");
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Match" }),
    );
    await waitFor(() =>
      expect(within(section).queryByText("Unmatched")).toBeNull(),
    );
    expect(decided).toEqual([
      ["POST u1", { ref: "anilist:show:104578", season: 1, episode: 1 }],
    ]);
  });

  test("changes the pick, and keeps the dialog open when refused", async () => {
    const { section, decided } = await openUnmatched(
      [unmatched()],
      problem(404, "episode-not-found"),
    );
    const dialog = await pick(
      section,
      "Attack on Titan",
      "Attack on Titan Part 2",
    );
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Change" }),
    );
    await userEvent.click(
      (await within(dialog).findAllByRole("option"))[1] as HTMLElement,
    );
    expect(within(dialog).getByLabelText("Season")).toHaveValue(3);
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Match" }),
    );
    await screen.findByText("episode-not-found");
    expect(dialog).toBeInTheDocument();
    expect(decided).toEqual([
      ["POST u1", { ref: "tmdb:show:1429", season: 3, episode: 13 }],
    ]);
  });

  test("a movie needs no episode", async () => {
    const movie = unmatched({ name: null, season: null, episodes: [] });
    const { section, decided } = await openUnmatched([movie]);
    const dialog = await pick(
      section,
      "Movie 1429 on TMDB",
      "Attack on Titan Part 2",
    );
    expect(within(dialog).queryByLabelText("Episode")).toBeNull();
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Match" }),
    );
    await waitFor(() =>
      expect(decided).toEqual([["POST u1", { ref: "anilist:show:104578" }]]),
    );
  });

  test("dismisses one after asking", async () => {
    const { section, decided } = await openUnmatched([unmatched()]);
    await userEvent.click(
      await within(section).findByRole("button", {
        name: "Dismiss Attack on Titan",
      }),
    );
    const dialog = await screen.findByRole("dialog");
    expect(decided).toEqual([]);
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Dismiss" }),
    );
    await waitFor(() =>
      expect(within(section).queryByText("Unmatched")).toBeNull(),
    );
    expect(decided).toEqual([["DELETE u1"]]);
  });

  test("says which episodes in runs", () => {
    const of = (episodes: number[]) => episodesOf({ season: 1, episodes });
    expect(of([4])).toBe("Season 1, episode 4");
    expect(of([1, 2, 3, 7, 9, 10])).toBe("Season 1, episodes 1–3, 7, 9–10");
  });
});
