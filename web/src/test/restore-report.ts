// What restoring a backup answers, for the import wizard's tests.
// Test-only: no page imports it.

import type { RestoreReport } from "@/api/schemas";

const NO_TALLY = { inserted: 0, updated: 0, unchanged: 0, skipped: 0 };

export function report(dryRun: boolean): RestoreReport {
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
    choices: NO_TALLY,
    positions: NO_TALLY,
    left_out_channels: [{ name: "Home hook", type: "webhook" }],
    changes: [
      { title: "tmdb:movie:550", action: "inserted" },
      { title: "anilist:show:21", action: "updated" },
      { title: "tmdb:movie:603", action: "unchanged" },
    ],
    warnings: ["A smart list filter was dropped."],
  };
}
