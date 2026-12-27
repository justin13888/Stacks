// An import, from the file to the library (docs/QA.md, "Imports"): the second
// account, which the journey left with a show and a film, uploads a TMDB list
// that disagrees with it about the show and names a title TMDB doesn't know.
// Nothing changes until both are settled and the import is adopted.

import { expect, type Page, test } from "@playwright/test";
import { signIn } from "./support/auth.ts";
import type { Backup } from "./support/backup.ts";
import { titles, users } from "./support/stack.ts";
import { expectToast } from "./support/ui.ts";

const MISNAMED = "Lanterns of Seoul";

const FILE = [
  {
    tmdb_id: 910001,
    title: titles.show.name,
    media_type: "tv",
    status: "Dropped",
    mood: "stormy",
  },
  {
    tmdb_id: 919999,
    title: MISNAMED,
    media_type: "tv",
    status: "Plan to Watch",
  },
];

/** What the account holds: each title's name, with its entry's status. */
async function library(page: Page): Promise<Record<string, string>> {
  const res = await page.request.get("/api/v1/exports/backup");
  expect(res.ok()).toBe(true);
  const backup = (await res.json()) as Backup;
  const names = new Map(backup.titles.map((t) => [t.id, t.name]));
  return Object.fromEntries(
    backup.entries.map((e) => [names.get(e.title_id) ?? "?", e.status]),
  );
}

test("upload a list, settle what it raises, and adopt it", async ({ page }) => {
  await signIn(page, users.second);
  const before = await library(page);
  const row = (name: string) => page.getByRole("listitem", { name });
  const adopt = page.getByRole("button", { name: "Adopt import" });

  await test.step("upload the file", async () => {
    await page.goto("/settings/import");
    await page.getByRole("radio", { name: /TMDB JSON/ }).check();
    await page.getByLabel("File").setInputFiles({
      name: "tmdb.json",
      mimeType: "application/json",
      buffer: Buffer.from(JSON.stringify(FILE)),
    });
    await page.getByRole("button", { name: "Upload and match" }).click();
    // The worker looks for jobs every ten seconds.
    await expect(page.getByText(/Nothing has changed yet/)).toBeVisible({
      timeout: 60_000,
    });
    await expect(adopt).toBeDisabled();
  });

  await test.step("take the file's side of a conflict", async () => {
    const show = row(titles.show.name);
    await expect(
      show.getByRole("button", { name: /^Status, library: / }),
    ).toHaveAttribute("aria-pressed", "true");
    const dropped = show.getByRole("button", {
      name: "Status, file: Dropped",
    });
    await dropped.click();
    await expect(dropped).toHaveAttribute("aria-pressed", "true");
  });

  await test.step("give the unmatched row its title", async () => {
    const lost = row(MISNAMED);
    await lost.getByRole("button", { name: "Search", exact: true }).click();
    await lost
      .getByRole("combobox", { name: `Search for ${MISNAMED}` })
      .fill("Seoul");
    await lost.getByRole("option", { name: titles.drama.name }).click();
    await expect(page.getByText("Every row found its title.")).toBeVisible();
  });

  await test.step("acknowledge the field nobody knows", async () => {
    await page.getByRole("button", { name: "Acknowledge all 1" }).click();
    await expect(adopt).toBeEnabled();
  });

  await test.step("the choices survive a reload, and nothing changed", async () => {
    await page.reload();
    await expect(adopt).toBeEnabled();
    await expect(
      row(titles.show.name).getByRole("button", {
        name: "Status, file: Dropped",
      }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(await library(page)).toEqual(before);
  });

  await test.step("adopt it", async () => {
    await adopt.click();
    await expectToast(page, "Import adopted");
    await expect(adopt).toBeHidden();
    expect(await library(page)).toEqual({
      ...before,
      [titles.show.name]: "dropped",
      [titles.drama.name]: "planning",
    });
    await page.goto(`/titles/${encodeURIComponent(titles.show.ref)}`);
    await expect(page.getByRole("combobox", { name: "Status" })).toHaveText(
      /Dropped/,
    );
  });
});
