// What a linked caller can play on Beam: links on the title page, a badge on
// the cards, and a page that stays as it is when a server does not answer.

import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, test } from "vitest";
import type {
  AvailabilityAnswer,
  AvailabilityRequest,
  AvailableTitle,
  Connection,
  ResumePosition,
  TitleSummary,
} from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import {
  type FakeApiOptions,
  fakeApi,
  makeEpisodes,
  makeTitle,
} from "@/test/fake-api";
import { json, problem, renderApp, renderWithClient } from "@/test/utils";
import { useIsPlayable } from "./use-availability";

const SHOW = makeTitle({
  ref: "tmdb:show:1396",
  title: "Breaking Bad",
  category: "series",
});
const PAGE = `/titles/${SHOW.ref}`;

function connection(
  server: string,
  state: Connection["state"] = "active",
): Connection {
  return {
    id: `link-${server}`,
    server,
    beam_account: "ada",
    state,
    connected_at: "2026-10-20T21:00:00Z",
    ended_at: null,
  };
}

function on(server: string): AvailableTitle["servers"][number] {
  const address = `https://${server.toLowerCase()}.example.test`;
  return {
    server,
    url: `${address}/show`,
    episodes: [1, 2].map((episode) => ({
      season: 1,
      episode,
      url: `${address}/e/${episode}`,
    })),
  };
}

function both(...servers: string[]): AvailabilityAnswer {
  return {
    titles: [{ ref: SHOW.ref, servers: servers.map(on) }],
    unanswered: [],
  };
}

/** The API for a caller with `links`, whose servers answer with `found`. */
function linked(
  links: Connection[],
  found: (asked: AvailabilityRequest) => AvailabilityAnswer | Response,
  options: Partial<FakeApiOptions> = {},
) {
  const asked: AvailabilityRequest[] = [];
  const fake = fakeApi({
    titles: [SHOW],
    seasons: {
      [SHOW.ref]: [{ season: { number: 1 }, episodes: makeEpisodes(1, 3) }],
    },
    ...options,
    extra: (request, path) => {
      if (path === "/connections") {
        return json({ items: links, next_cursor: null });
      }
      if (path === "/availability") {
        const body = fake.writesTo(path).at(-1)?.body as AvailabilityRequest;
        asked.push(body);
        const answer = found(body);
        return answer instanceof Response ? answer : json(answer);
      }
      return options.extra?.(request, path);
    },
  });
  return { ...fake, asked };
}

describe("the title page", () => {
  test("plays the title and its episodes on the one server", async () => {
    const { asked } = linked([connection("Den")], () => both("Den"));
    const { container } = renderApp(PAGE);
    const play = await screen.findByRole("link", { name: "Play on Beam" });
    expect(play).toHaveAttribute("href", "https://den.example.test/show");
    const episode = await screen.findByRole("link", {
      name: "Play S1E2 on Beam",
    });
    expect(episode).toHaveAttribute("href", "https://den.example.test/e/2");
    expect(screen.queryByRole("link", { name: /S1E3/ })).toBeNull();
    expect(asked[0]).toEqual({ titles: [SHOW.ref], episodes: true });
    await expectNoSeriousA11yViolations(container);
  });

  test("names the servers when there are several", async () => {
    linked([connection("Den"), connection("Attic")], () =>
      both("Den", "Attic"),
    );
    renderApp(PAGE);
    for (const server of ["Den", "Attic"]) {
      const link = await screen.findByRole("link", {
        name: `Play on Beam (${server})`,
      });
      expect(link).toHaveAttribute(
        "href",
        `https://${server.toLowerCase()}.example.test/show`,
      );
      expect(
        await screen.findByRole("link", {
          name: `Play S1E1 on Beam (${server})`,
        }),
      ).toBeVisible();
    }
  });

  test("resumes what is in progress", async () => {
    const stopped: ResumePosition = {
      id: "0194214d-9b00-7c4e-9a6f-000000000001",
      season: 1,
      episode: 2,
      position_ms: 60_000,
      duration_ms: null,
      changed_at: "2026-10-20T21:00:00Z",
    };
    linked([connection("Den")], () => both("Den"), {
      positions: { [SHOW.ref]: [stopped] },
    });
    renderApp(PAGE);
    for (const name of [
      "Resume on Beam",
      "Resume S1E2 on Beam",
      "Play S1E1 on Beam",
    ]) {
      expect(await screen.findByRole("link", { name })).toBeVisible();
    }
  });

  test("resumes a show the caller is watching", async () => {
    linked([connection("Den")], () => both("Den"), {
      entries: { [SHOW.ref]: { status: "watching" } },
    });
    renderApp(PAGE);
    expect(
      await screen.findByRole("link", { name: "Resume on Beam" }),
    ).toBeVisible();
  });

  test("says quietly which server did not answer", async () => {
    linked([connection("Den")], () => ({ titles: [], unanswered: ["Den"] }));
    renderApp(PAGE);
    expect(await screen.findByText(/^Den didn't answer/)).toBeVisible();
    expect(screen.getByRole("heading", { name: "Breaking Bad" })).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("link", { name: /on Beam/ })).toBeNull();
  });

  test("shows nothing when it cannot ask", async () => {
    const { asked } = linked([connection("Den")], () => problem(500));
    renderApp(PAGE);
    await waitFor(() => expect(asked.length).toBeGreaterThan(0));
    await screen.findByRole("heading", { name: "Breaking Bad" });
    expect(screen.queryByRole("region", { name: "Beam" })).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("signs the caller out when the session has ended", async () => {
    linked([connection("Den")], () => problem(401));
    renderApp(PAGE);
    expect(await screen.findByTestId("login-page")).toBeInTheDocument();
  });

  test("never asks for a caller without a link in use", async () => {
    const { asked, api } = linked(
      [connection("Den", "ended"), connection("Attic", "server_removed")],
      () => both("Den"),
    );
    renderApp(PAGE);
    await screen.findByRole("button", { name: /^S1E1/ });
    await waitFor(() =>
      expect(
        api.mock.calls.some(([url]) => String(url).includes("/connections")),
      ).toBe(true),
    );
    expect(asked).toEqual([]);
  });
});

/** Shows up once the movie `id` is known to be playable. */
function Mark({ id }: { id: number }) {
  return useIsPlayable(`tmdb:movie:${id}`) ? <li>{id}</li> : null;
}

describe("the cards", () => {
  function card(id: number): TitleSummary {
    return {
      ref: `tmdb:movie:${id}`,
      title: `Movie ${id}`,
      kind: "movie",
      category: "movie",
      genres: [],
      library: null,
    };
  }

  test("a grid asks once, and marks what can be played", async () => {
    const { asked } = linked(
      [connection("Den")],
      ({ titles }) => ({
        titles: titles
          .filter((ref) => ref === "tmdb:movie:2")
          .map((ref) => ({ ref, servers: [on("Den")] })),
        unanswered: [],
      }),
      {
        extra: (_request, path) =>
          path === "/feeds/trending"
            ? json({
                items: [card(1), card(2)],
                next_cursor: null,
                degraded: [],
                unreadable: 0,
              })
            : undefined,
      },
    );
    renderApp("/discover/trending");
    const playable = await screen.findByRole("article", { name: "Movie 2" });
    expect(await within(playable).findByText("On Beam")).toBeInTheDocument();
    const other = screen.getByRole("article", { name: "Movie 1" });
    expect(within(other).queryByText("On Beam")).toBeNull();
    expect(asked).toEqual([{ titles: ["tmdb:movie:1", "tmdb:movie:2"] }]);
  });

  test("a grid signs the caller out when the session has ended", async () => {
    const { asked } = linked([connection("Den")], () => problem(401), {
      extra: (_request, path) =>
        path === "/feeds/trending"
          ? json({
              items: [card(1), card(2)],
              next_cursor: null,
              degraded: [],
              unreadable: 0,
            })
          : undefined,
    });
    renderApp("/discover/trending");
    expect(await screen.findByTestId("login-page")).toBeInTheDocument();
    expect(asked[0]?.titles).toEqual(["tmdb:movie:1", "tmdb:movie:2"]);
  });

  test("more than a hundred cards ask a hundred at a time", async () => {
    const { asked } = linked([connection("Den")], ({ titles }) => ({
      titles: titles.map((ref) => ({ ref, servers: [on("Den")] })),
      unanswered: [],
    }));
    renderWithClient(
      <ul>
        {Array.from({ length: 130 }, (_, id) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: it is the title
          <Mark key={id} id={id} />
        ))}
      </ul>,
    );
    await waitFor(() =>
      expect(screen.getAllByRole("listitem")).toHaveLength(130),
    );
    expect(asked.map(({ titles }) => titles.length)).toEqual([100, 30]);
  });
});
