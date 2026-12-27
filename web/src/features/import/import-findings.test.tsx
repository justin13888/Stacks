// The parts of a file an import did not keep: what couldn't be read, page by
// page, and what has no place in Stacks, once asked for.

import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type {
  FindingCounts,
  ImportDetail,
  ImportFinding,
  ImportItem,
} from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import { BEBOP, BROKEN, TRASHED } from "@/test/plan-server";
import {
  json,
  makeSession,
  mockApi,
  renderApp,
  requestsOf,
} from "@/test/utils";

const ID = "0190a8e0-0000-7000-8000-0000000000i1";

const STATUS: ImportFinding = {
  number: 1,
  acknowledged: false,
  group: "unexpected",
  row: 2,
  path: "/myanimelist/anime[2]/my_status",
  value: "Abandoned",
  reason: "not a status Stacks knows",
};
const BADGE: ImportFinding = {
  number: 3,
  acknowledged: true,
  group: "unexpected",
  row: null,
  path: "/myanimelist/myinfo/user_badge",
  value: "",
  reason: "Stacks does not know this field",
};
const PRIORITY: ImportFinding = {
  number: 2,
  acknowledged: false,
  group: "no_place",
  row: 1,
  path: "/myanimelist/anime[1]/my_priority",
  value: "HIGH",
  reason: null,
};

function show(findings: FindingCounts | null, items: ImportItem[] = []) {
  const detail: ImportDetail = {
    id: ID,
    source: "mal_xml",
    status: "planned",
    size: 1024,
    counts: {
      total: 2,
      matched: 1,
      applied: 0,
      set_aside: 0,
      unmatched: 0,
      failed: 1,
      pending_retry: 0,
    },
    findings,
    created_at: "2026-10-20T20:00:00Z",
    readiness: {
      ready: true,
      undecided: [],
      same_title: [],
      unacknowledged: findings?.unexpected ?? 0,
    },
    items,
  };
  const acknowledged: unknown[] = [];
  const api = mockApi(async (request) => {
    const url = new URL(request.url);
    const path = url.pathname.replace(/^\/api\/v1/, "");
    if (path === "/sessions/current") return json(makeSession());
    if (path === "/imports") return json({ items: [], next_cursor: null });
    if (path === `/imports/${ID}`) return json(detail);
    if (path === `/imports/${ID}/findings` && request.method === "PATCH") {
      acknowledged.push(await request.json());
      detail.readiness = { ...detail.readiness, unacknowledged: 0 };
      return json(detail);
    }
    if (path === `/imports/${ID}/findings`) {
      const row = url.searchParams.get("row");
      if (row !== null)
        return json({
          items: [{ ...STATUS, row: Number(row) }, PRIORITY],
          next_cursor: null,
        });
      if (url.searchParams.get("group") === "no_place")
        return json({ items: [PRIORITY], next_cursor: null });
      return url.searchParams.get("cursor") === "two"
        ? json({ items: [BADGE], next_cursor: null })
        : json({ items: [STATUS], next_cursor: "two" });
    }
    return undefined;
  });
  const { container } = renderApp(`/settings/import?import=${ID}`);
  return { api, acknowledged, container };
}

async function summary() {
  return screen.findByLabelText("Import summary", undefined, { timeout: 5000 });
}

describe("what an import did not keep", () => {
  test("shows each unexpected part with its place, value and reason", async () => {
    const { container } = show({ unexpected: 2, no_place: 0 });
    const section = await screen.findByRole(
      "region",
      { name: "Unexpected parts of the file" },
      { timeout: 5000 },
    );
    expect(section).toHaveTextContent("2 parts of the file couldn't be read");
    const first = await within(section).findByRole("listitem");
    expect(first).toHaveTextContent("Row 2 · /myanimelist/anime[2]/my_status");
    expect(first).toHaveTextContent("Abandoned");
    expect(first).toHaveTextContent("not a status Stacks knows");

    await userEvent.click(
      within(section).getByRole("button", { name: "Show more" }),
    );
    await waitFor(() =>
      expect(within(section).getAllByRole("listitem")).toHaveLength(2),
    );
    const second = within(section).getAllByRole("listitem")[1];
    expect(second).toHaveTextContent("The file itself");
    expect(second).toHaveTextContent("(empty)");
    expect(
      within(section).queryByRole("button", { name: "Show more" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByText(/no place in Stacks/)).not.toBeInTheDocument();
    await expectNoSeriousA11yViolations(container);
  });

  test("asks for the unexpected parts to be acknowledged, one or all", async () => {
    const { acknowledged } = show({ unexpected: 2, no_place: 0 });
    const section = await screen.findByRole(
      "region",
      { name: "Unexpected parts of the file" },
      { timeout: 5000 },
    );
    await userEvent.click(
      await within(section).findByRole("button", {
        name: `Acknowledge ${STATUS.path}`,
      }),
    );
    await waitFor(() => expect(acknowledged).toEqual([{ numbers: [1] }]));
  });

  test("acknowledges every part at once", async () => {
    const { acknowledged } = show({ unexpected: 2, no_place: 0 });
    const all = await screen.findByRole(
      "button",
      { name: "Acknowledge all 2" },
      { timeout: 5000 },
    );
    await userEvent.click(all);
    await waitFor(() => expect(acknowledged).toEqual([{}]));
    await waitFor(() => expect(all).not.toBeInTheDocument());
  });

  test("lists what has no place only once it is opened", async () => {
    const { api } = show({ unexpected: 0, no_place: 1 });
    await summary();
    const fold = screen.getByText("1 part of the file with no place in Stacks");
    const asked = () =>
      requestsOf(api).filter((r) => r.includes(`/imports/${ID}/findings`));
    expect(asked()).toHaveLength(0);
    await userEvent.click(fold);
    expect(await screen.findByText("HIGH")).toBeInTheDocument();
    expect(asked()).toHaveLength(1);
    expect(
      screen.queryByRole("region", { name: "Unexpected parts of the file" }),
    ).not.toBeInTheDocument();
  });

  test("each row says what of it was not kept, and lists it once opened", async () => {
    const both = { unexpected: 1, no_place: 1 };
    const { api, acknowledged, container } = show(both, [
      { ...BEBOP, findings: both },
      { ...BROKEN, findings: { unexpected: 1, no_place: 0 } },
      { ...TRASHED, findings: { unexpected: 0, no_place: 0 } },
    ]);
    const row = (name: string) =>
      screen.findByRole("listitem", { name }, { timeout: 5000 });
    const bebop = await row("Cowboy Bebop");
    const said = within(bebop).getByText(
      "1 part of this row couldn't be read · 1 part of this row with no place in Stacks",
    );
    expect(await row("Some obscure OVA")).toHaveTextContent(
      "1 part of this row couldn't be read",
    );
    expect(await row("Hellsing")).not.toHaveTextContent("of this row");
    expect(requestsOf(api).some((r) => r.includes("row="))).toBe(false);

    await userEvent.click(said);
    expect(await within(bebop).findByText("Abandoned")).toBeInTheDocument();
    expect(within(bebop).getByText("HIGH")).toBeInTheDocument();
    expect(requestsOf(api).some((r) => r.includes("row=1"))).toBe(true);
    await expectNoSeriousA11yViolations(container);
    // Only what was not expected has to be acknowledged.
    await userEvent.click(
      within(bebop).getByRole("button", { name: /^Acknowledge / }),
    );
    await waitFor(() => expect(acknowledged).toEqual([{ numbers: [1] }]));
  });

  test.each([
    ["everything was kept", { unexpected: 0, no_place: 0 }],
    ["it was read before findings were kept", null],
  ])("says nothing when %s", async (_, findings) => {
    const { api } = show(findings);
    await summary();
    expect(screen.queryByText(/of the file/)).not.toBeInTheDocument();
    expect(requestsOf(api).some((r) => r.includes("findings"))).toBe(false);
  });
});
