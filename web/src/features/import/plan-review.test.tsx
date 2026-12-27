// Going over an import's plan in the real app: what each row does, giving a
// row a title or setting it aside, choosing a side, and adopting.

import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import {
  BEBOP,
  BROKEN,
  detailOf,
  EVA,
  openPlan,
  plan,
  TRASHED,
  values,
} from "@/test/plan-server";
import { problem, requestsOf } from "@/test/utils";

const row = (name: string) =>
  screen.findByRole("listitem", { name }, { timeout: 5000 });
const press = (name: string | RegExp, within_: HTMLElement = document.body) =>
  userEvent.click(within(within_).getByRole("button", { name }));

describe("an import's plan", () => {
  test("shows how a row was matched, both values, and what is used", async () => {
    const { container } = openPlan(detailOf([BEBOP, EVA, BROKEN, TRASHED]));
    const bebop = await row("Cowboy Bebop");
    expect(bebop).toHaveTextContent("matched by its name, 91% sure");
    expect(bebop).toHaveTextContent("Changes in your library: score 9.0.");
    const pressed = (name: string) =>
      within(bebop).getByRole("button", { name }).getAttribute("aria-pressed");
    expect(pressed("Watched, library: 5 episodes")).toBe("true");
    expect(pressed("Watched, file: 12 episodes")).toBe("false");
    expect(pressed("Score, library: Nothing")).toBe("false");
    expect(await row("Hellsing")).toHaveTextContent("Stays in your trash");
    expect(screen.getByText(/as it was on/)).toBeInTheDocument();

    // What is left, and no adopting until it is done.
    const adopt = screen.getByRole("region", { name: "Adopt this import" });
    expect(adopt).toHaveTextContent("2 rows need a title");
    expect(
      within(adopt).getByRole("button", { name: "Adopt import" }),
    ).toBeDisabled();

    await press("1 worth a check");
    expect(
      screen.queryByRole("listitem", { name: "Hellsing" }),
    ).not.toBeInTheDocument();
    await expectNoSeriousA11yViolations(container);
  });

  test("a field, a row and every row can go the file's way", async () => {
    const { sent } = openPlan(detailOf([BEBOP, TRASHED]));
    await press("Watched, file: 12 episodes", await row("Cowboy Bebop"));
    await press("Use the file for Cowboy Bebop");
    await press("Keep my library for Cowboy Bebop");
    await press("Use the file for everything");
    await press("Undo all choices");
    await press("In your trash, file: Restore it");
    await waitFor(() => expect(sent).toHaveLength(6));
    expect(sent.map((s) => s.body)).toEqual([
      { action: "use", side: "file", rows: [1], fields: ["episodes"] },
      { action: "use", side: "file", rows: [1] },
      { action: "use", side: "library", rows: [1] },
      { action: "use", side: "file" },
      { action: "reset" },
      { action: "use", side: "file", rows: [4], fields: ["trash"] },
    ]);
    expect(new Set(sent.map((s) => s.request))).toEqual(
      new Set(["PATCH /items"]),
    );
  });

  test("a row gets a candidate, a title searched for, or is set aside", async () => {
    const { api, sent } = openPlan(
      detailOf([BEBOP, EVA, BROKEN]),
      ({ body }) =>
        (body as { action?: string }).action === "set_aside"
          ? detailOf([BEBOP, EVA, { ...BROKEN, outcome: "set_aside" }])
          : detailOf([BEBOP, EVA, BROKEN]),
    );
    const eva = await row("Evangelion");
    expect(eva).toHaveTextContent("mal:30");
    expect(eva).toHaveTextContent("62% match");
    await press("Use Neon Genesis Evangelion for Evangelion", eva);
    // Nothing is searched for until it is asked.
    expect(requestsOf(api).some((r) => r.includes("/search"))).toBe(false);
    await press("Search", eva);
    await userEvent.click(
      await within(eva).findByRole("option", { name: "Evangelion: 1.0" }),
    );
    // A row that has a title can be given another.
    const bebop = await row("Cowboy Bebop");
    await press("Change the title of Cowboy Bebop", bebop);
    expect(
      within(bebop).queryByRole("button", { name: /^Use Cowboy Bebop for/ }),
    ).not.toBeInTheDocument();
    await press("Use Cowboy Bebop: The Movie for Cowboy Bebop", bebop);
    const broken = await row("Some obscure OVA");
    expect(broken).toHaveTextContent("not one Stacks knows");
    await press("Set Some obscure OVA aside", broken);
    await userEvent.click(
      await screen.findByRole("button", { name: "Show 1 set aside" }),
    );
    await press("Include Some obscure OVA again");
    await waitFor(() =>
      expect(sent).toEqual([
        { request: "PATCH /items/2", body: { title: "anilist:show:30" } },
        { request: "PATCH /items/2", body: { title: "anilist:show:2759" } },
        { request: "PATCH /items/1", body: { title: "anilist:movie:5" } },
        {
          request: "PATCH /items",
          body: { action: "set_aside", rows: [3] },
        },
        { request: "PATCH /items", body: { action: "include", rows: [3] } },
      ]),
    );
  });

  test("rows without a title are set aside at once, and one of a title used", async () => {
    const twin = {
      ...BEBOP,
      row: 5,
      source: { title: "Bebop again", numbers: [] },
    };
    const same = detailOf([BEBOP, EVA, BROKEN, twin]);
    same.readiness.same_title = [[1, 5]];
    const { sent } = openPlan(same);
    await row("Bebop again");
    await press("Set all 2 aside");
    await press("Use row 5, Bebop again");
    await waitFor(() =>
      expect(sent.map((s) => s.body)).toEqual([
        { action: "set_aside" },
        { action: "set_aside", rows: [1] },
      ]),
    );
  });

  test("adopting applies it, and then only shows what was done", async () => {
    const { sent } = openPlan(detailOf([BEBOP]), () =>
      detailOf([{ ...BEBOP, outcome: "applied" }], { status: "adopted" }),
    );
    await row("Cowboy Bebop");
    await press("Adopt import");
    expect(await screen.findByText(/Changed in your library/)).toBeVisible();
    expect(sent).toEqual([{ request: "POST /adoptions", body: undefined }]);
    for (const gone of ["Adopt import", "Set Cowboy Bebop aside"]) {
      expect(
        screen.queryByRole("button", { name: gone }),
      ).not.toBeInTheDocument();
    }
  });

  test("a library that moved on is said so, and the plan asked for again", async () => {
    const server = openPlan(detailOf([BEBOP]), () => {
      const again = { ...BEBOP, plan: plan({ refreshed: true }) };
      server.set(detailOf([again]));
      return problem(409, "import-plan-outdated");
    });
    await row("Cowboy Bebop");
    await press("Adopt import");
    expect(
      await screen.findByText(/nothing was applied. 1 title was compared/),
    ).toBeInTheDocument();
    expect(await row("Cowboy Bebop")).toHaveTextContent("Compared again");
    expect(screen.getByRole("button", { name: "Adopt import" })).toBeEnabled();
  });

  test("discarding asks first", async () => {
    const { sent } = openPlan(detailOf([BEBOP]));
    await row("Cowboy Bebop");
    await press("Discard");
    expect(sent).toEqual([]);
    await press("Discard import", await screen.findByRole("dialog"));
    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "Adopt import" }),
      ).not.toBeInTheDocument(),
    );
    expect(sent).toEqual([{ request: "DELETE", body: undefined }]);
  });

  test("a new title says everything it brings", async () => {
    const result = {
      status: "completed" as const,
      score: 80,
      runs: 2,
      completed: { date: "2020-05-01", precision: "month" as const },
      tags: ["cozy"],
      favourite: true,
      notes: "Rewatch in winter",
    };
    openPlan(
      detailOf([
        { ...BEBOP, plan: plan({ file: result, result, plays: 26 }) },
        { ...TRASHED, plan: plan({ effect: "restored" }) },
      ]),
    );
    expect(await row("Cowboy Bebop")).toHaveTextContent(
      "Joins your library: Completed · score 8.0 · watched 2 times · finished May 2020 · tags cozy · a favourite · notes “Rewatch in winter” · 26 episodes logged.",
    );
    expect(await row("Hellsing")).toHaveTextContent(
      "Comes back from your trash.",
    );
  });

  test("an import from before there were plans lists its rows", async () => {
    const old = { ...TRASHED, outcome: "applied" as const, plan: undefined };
    openPlan(
      detailOf([{ ...old, match_method: undefined }], { status: "adopted" }),
    );
    const hellsing = await row("Hellsing");
    expect(hellsing).toHaveTextContent("Row 4: “Hellsing”");
    expect(hellsing).not.toHaveTextContent("matched");
  });

  // Compared only as far as both dates know: 2020 is not before June 2020.
  test.each([
    { start: "2020-05-02", end: "2020-05-01", known: "day", clash: true },
    { start: "2020-06-01", end: "2020-01-01", known: "year", clash: false },
    { start: "2020-06-15", end: "2020-06-01", known: "month", clash: false },
    { start: "2020-06-15", end: "2020-05-01", known: "month", clash: true },
    { start: "2020-06-01", end: "2019-01-01", known: "year", clash: true },
  ] as const)(
    "says why the file's dates are not used: $start to $end, to the $known: $clash",
    async ({ start, end, known, clash }) => {
      const file = values({
        started: { date: start, precision: "day" },
        completed: { date: end, precision: known },
      });
      const dates = plan({
        file,
        fields: [
          { field: "started", using: "library", conflict: true },
          { field: "completed", using: "library", conflict: true },
        ],
      });
      openPlan(detailOf([{ ...BEBOP, plan: dates }, TRASHED]));
      const text = (await row("Cowboy Bebop")).textContent ?? "";
      expect(
        text.includes("the first watch would finish before it starts"),
      ).toBe(clash);
      expect(await row("Hellsing")).not.toHaveTextContent("dates are kept");
    },
  );

  test("a long plan shows a page of rows at a time", async () => {
    const many = Array.from({ length: 60 }, (_, n) => ({
      ...BEBOP,
      row: n + 1,
      source: { title: `Show ${n + 1}`, numbers: [] },
    }));
    openPlan(detailOf(many));
    await row("Show 50");
    expect(screen.queryByRole("listitem", { name: "Show 51" })).toBeNull();
    await press("Show more (10 left)");
    expect(await row("Show 60")).toBeInTheDocument();
  });
});
