// The import wizard in the real app: every source, the backup dry run, and
// the progress of a queued import. Its plan is in `plan-review.test.tsx`.

import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type {
  Import,
  ImportDetail,
  ImportSource,
  RestoreReport,
} from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import {
  json,
  makeSession,
  mockApi,
  renderApp,
  requestsOf,
} from "@/test/utils";

const IMPORT_ID = "0190a8e0-0000-7000-8000-0000000000i1";

const NO_TALLY = { inserted: 0, updated: 0, unchanged: 0, skipped: 0 };

function report(dryRun: boolean): RestoreReport {
  return {
    read_version: 1,
    mode: "merge",
    dry_run: dryRun,
    settings_changed: false,
    titles: { matched: 3, created: 1 },
    entries: { inserted: 2, updated: 1, unchanged: 1, skipped: 0 },
    runs: NO_TALLY,
    plays: { inserted: 12, updated: 0, unchanged: 0, skipped: 0 },
    events: NO_TALLY,
    entry_tags: NO_TALLY,
    lists: NO_TALLY,
    list_items: NO_TALLY,
    tags: NO_TALLY,
    blocklist: NO_TALLY,
    notifications: NO_TALLY,
    left_out_channels: [{ name: "Home hook", type: "webhook" }],
    changes: [
      { title: "tmdb:movie:550", action: "inserted" },
      { title: "anilist:show:21", action: "updated" },
      { title: "tmdb:movie:603", action: "unchanged" },
    ],
    warnings: ["A smart list filter was dropped."],
  };
}

function importOf(
  source: ImportSource,
  status: Import["status"],
  counts: Partial<Import["counts"]> = {},
): ImportDetail {
  return {
    id: IMPORT_ID,
    source,
    status,
    filename: "animelist.xml",
    size: 1024,
    counts: {
      total: 4,
      matched: 0,
      applied: 0,
      set_aside: 0,
      unmatched: 0,
      failed: 0,
      pending_retry: 0,
      ...counts,
    },
    created_at: "2026-10-20T12:00:00Z",
    started_at: "2026-10-20T12:00:01Z",
    readiness: {
      ready: true,
      undecided: [],
      same_title: [],
      unacknowledged: 0,
    },
    items: [],
  };
}

const PLANNED = importOf("mal_xml", "planned", { matched: 1, unmatched: 3 });

interface Upload {
  path: string;
  query: string;
  fields: Record<string, string>;
  /** The file part's contents. */
  file: string | null;
}

/**
 * The imports API. `gets` lists, in order, what each `GET /imports/{id}`
 * answers (the last one repeats), so a test can watch an import progress.
 */
function importServer(options: { gets?: ImportDetail[] } = {}) {
  const uploads: Upload[] = [];
  const gets = options.gets ?? [PLANNED];
  let reads = 0;
  const api = mockApi(async (request, body) => {
    const url = new URL(request.url);
    const path = url.pathname.replace(/^\/api\/v1/, "");
    const method = request.method;
    if (method === "GET" && path === "/sessions/current") {
      return json(makeSession());
    }
    if (
      method === "POST" &&
      (path === "/imports" || path === "/imports/backup")
    ) {
      // Read from the FormData the app built, not `request.formData()`:
      // from Node 24 undici drops jsdom's File when it builds the Request.
      if (!(body instanceof FormData)) throw new Error("not a FormData body");
      const fields: Record<string, string> = {};
      let file: string | null = null;
      for (const [name, value] of body.entries()) {
        if (typeof value === "string") fields[name] = value;
        else file = await value.text();
      }
      uploads.push({ path, query: url.search, fields, file });
      if (path === "/imports/backup") {
        return json(report(url.searchParams.get("dry_run") === "true"));
      }
      const { items: _items, ...queued } = importOf(
        fields.source as ImportSource,
        "pending",
      );
      return json(queued, 202, { location: `/api/v1/imports/${IMPORT_ID}` });
    }
    if (method === "GET" && path === "/imports") {
      return json({
        items: uploads.length ? [PLANNED] : [],
        next_cursor: null,
      });
    }
    if (method === "GET" && path === `/imports/${IMPORT_ID}`) {
      const answer = gets[Math.min(reads, gets.length - 1)];
      reads += 1;
      return json(answer);
    }
    return undefined;
  });
  return { api, uploads };
}

function fileOf(name: string, type: string) {
  return new File([`contents of ${name}`], name, { type });
}

async function pickSource(label: string) {
  await userEvent.click(
    await screen.findByRole(
      "radio",
      { name: new RegExp(label) },
      { timeout: 5000 },
    ),
  );
}

describe("import wizard", () => {
  test.each([
    ["MyAnimeList XML", "mal_xml", "animelist.xml", "text/xml"],
    ["MyAnimeList JSON", "mal_json", "animelist.json", "application/json"],
    ["TMDB JSON", "tmdb_json", "tmdb.json", "application/json"],
  ] as const)(
    "%s is uploaded as an import and its summary shows",
    async (label, source, filename, type) => {
      const server = importServer();
      const { router } = renderApp("/settings/import");
      await pickSource(label);
      await userEvent.upload(
        screen.getByLabelText("File"),
        fileOf(filename, type),
      );
      expect(
        screen.getByText(/Your library doesn't change yet/),
      ).toBeInTheDocument();
      await userEvent.click(
        screen.getByRole("button", { name: "Upload and match" }),
      );

      const summary = await screen.findByLabelText(
        "Import summary",
        undefined,
        {
          timeout: 5000,
        },
      );
      expect(server.uploads).toEqual([
        {
          path: "/imports",
          query: "",
          fields: { source },
          file: `contents of ${filename}`,
        },
      ]);
      // The import's address is in the URL, so a reload comes back to it.
      expect(router.state.location.search).toEqual({ import: IMPORT_ID });
      expect(
        within(summary).getByText("Unmatched").nextSibling,
      ).toHaveTextContent("3");
    },
  );

  test("an import that can't be read isn't polled again", async () => {
    const api = mockApi((request) => {
      const path = new URL(request.url).pathname.replace(/^\/api\/v1/, "");
      if (path === "/sessions/current") return json(makeSession());
      if (path === "/imports") return json({ items: [], next_cursor: null });
      return undefined;
    });
    renderApp(`/settings/import?import=${IMPORT_ID}`);
    await screen.findByRole("alert", undefined, { timeout: 5000 });
    const reads = () =>
      requestsOf(api).filter((r) => r === `GET /api/v1/imports/${IMPORT_ID}`)
        .length;
    const before = reads();
    expect(before).toBeGreaterThan(0);
    // Longer than the 2 s poll.
    await new Promise((resolve) => setTimeout(resolve, 2500));
    expect(reads()).toBe(before);
  });

  test("a running import is polled until it finishes", async () => {
    importServer({
      gets: [
        importOf("mal_xml", "running", { matched: 1, pending_retry: 3 }),
        PLANNED,
      ],
    });
    renderApp(`/settings/import?import=${IMPORT_ID}`);
    expect(
      await screen.findByText("1 of 4 rows read", undefined, { timeout: 5000 }),
    ).toBeInTheDocument();
    expect(
      await screen.findByText(/Nothing has changed yet/, undefined, {
        timeout: 5000,
      }),
    ).toBeInTheDocument();
    expect(screen.queryByText("1 of 4 rows read")).not.toBeInTheDocument();
  });

  test("a backup is previewed with a dry run and written only once confirmed", async () => {
    const server = importServer();
    renderApp("/settings/import");
    await pickSource("Stacks backup");
    await userEvent.upload(
      screen.getByLabelText("File"),
      fileOf("stacks-backup.json", "application/json"),
    );
    await userEvent.click(
      screen.getByRole("button", { name: "Preview restore" }),
    );

    const preview = await screen.findByRole("region", {
      name: "Restore preview",
    });
    expect(preview).toHaveTextContent("nothing has changed yet");
    expect(
      within(preview).getByRole("row", { name: /Library entries 2 1 1 0/ }),
    ).toBeInTheDocument();
    expect(preview).toHaveTextContent(
      "2 library entries would be added or changed",
    );
    expect(preview).toHaveTextContent("A smart list filter was dropped.");
    expect(preview).toHaveTextContent("Home hook (webhook)");
    expect(server.uploads.map((u) => u.query)).toEqual([
      "?mode=merge&dry_run=true",
    ]);

    // Asking to restore opens a confirmation; cancelling writes nothing.
    await userEvent.click(
      within(preview).getByRole("button", { name: "Restore backup" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Restore this backup?",
    });
    expect(dialog).toHaveTextContent("in merge mode");
    expect(dialog).toHaveTextContent("Nothing is deleted.");
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Cancel" }),
    );
    expect(server.uploads).toHaveLength(1);

    await userEvent.click(
      within(preview).getByRole("button", { name: "Restore backup" }),
    );
    await userEvent.click(
      within(
        await screen.findByRole("dialog", { name: "Restore this backup?" }),
      ).getByRole("button", { name: "Restore" }),
    );
    expect(
      await screen.findByRole("region", { name: "Restore summary" }),
    ).toHaveTextContent("2 library entries were added or changed");
    expect(server.uploads.map((u) => [u.query, u.file])).toEqual([
      ["?mode=merge&dry_run=true", "contents of stacks-backup.json"],
      ["?mode=merge", "contents of stacks-backup.json"],
    ]);
  });

  test("changing the restore mode discards the preview", async () => {
    const server = importServer();
    renderApp("/settings/import");
    await pickSource("Stacks backup");
    await userEvent.upload(
      screen.getByLabelText("File"),
      fileOf("stacks-backup.json", "application/json"),
    );
    await userEvent.click(
      screen.getByRole("button", { name: "Preview restore" }),
    );
    await screen.findByRole("region", { name: "Restore preview" });
    await userEvent.click(
      screen.getByRole("combobox", { name: "Restore mode" }),
    );
    await userEvent.click(
      await screen.findByRole("option", { name: /^Overwrite/ }),
    );
    expect(
      screen.queryByRole("region", { name: "Restore preview" }),
    ).not.toBeInTheDocument();
    await userEvent.click(
      screen.getByRole("button", { name: "Preview restore" }),
    );
    const preview = await screen.findByRole("region", {
      name: "Restore preview",
    });
    expect(server.uploads.map((u) => u.query)).toEqual([
      "?mode=merge&dry_run=true",
      "?mode=overwrite&dry_run=true",
    ]);

    // Overwrite's confirmation says it can clear values and move rows to
    // the Trash, rather than that nothing is deleted.
    await userEvent.click(
      within(preview).getByRole("button", { name: "Restore backup" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Restore this backup?",
    });
    expect(dialog).toHaveTextContent("in overwrite mode");
    expect(dialog).toHaveTextContent("is cleared");
    expect(dialog).toHaveTextContent("moves to your Trash");
    expect(dialog).not.toHaveTextContent("Nothing is deleted");
  });
});

describe("the wizard", () => {
  test("the wizard has no serious accessibility violations", async () => {
    importServer();
    const { container } = renderApp("/settings/import");
    await pickSource("Stacks backup");
    await expectNoSeriousA11yViolations(container);
  });
});
