// The files the import wizard reads, and how an import's state reads in words.

import type {
  ImportItem,
  ImportSource,
  ImportStatus,
  RestoreMode,
} from "@/api/schemas";

/** What the wizard can read: a Stacks backup, or another tracker's export. */
export type WizardSource = "backup" | ImportSource;

export interface SourceInfo {
  label: string;
  description: string;
  /** The file picker's `accept`. */
  accept: string;
}

export const SOURCES: Record<WizardSource, SourceInfo> = {
  backup: {
    label: "Stacks backup",
    description:
      "A backup taken from Backup & export. Restores everything it holds, with a preview first.",
    accept: ".json,application/json",
  },
  mal_xml: {
    label: "MyAnimeList XML",
    description:
      "The anime list from MyAnimeList's “Export my list” page. MAL downloads it as .xml.gz: unzip it first.",
    accept: ".xml,application/xml,text/xml",
  },
  mal_json: {
    label: "MyAnimeList JSON",
    description:
      "Your anime list as the MyAnimeList API returns it, saved as JSON.",
    accept: ".json,application/json",
  },
  tmdb_json: {
    label: "TMDB JSON",
    description:
      "Your TMDB ratings, watchlist and favourites, as the TMDB account API returns them.",
    accept: ".json,application/json",
  },
  mdl_paste: {
    label: "MyDramaList",
    description:
      "MyDramaList has no export, so copy your list's page and paste it here.",
    accept: ".txt,text/plain",
  },
};

export const WIZARD_SOURCES = Object.keys(SOURCES) as WizardSource[];

export const SOURCE_LABELS: Record<ImportSource, string> = {
  mal_xml: SOURCES.mal_xml.label,
  mal_json: SOURCES.mal_json.label,
  tmdb_json: SOURCES.tmdb_json.label,
  mdl_paste: SOURCES.mdl_paste.label,
};

export const MODE_OPTIONS: readonly { value: RestoreMode; label: string }[] = [
  { value: "merge", label: "Merge: add what's missing, keep what I have" },
  { value: "skip", label: "Skip: leave existing rows untouched" },
  { value: "overwrite", label: "Overwrite: the backup's values win" },
];

/**
 * What a restore in each mode does to what you already have, as
 * `core/src/import_export/backup/restore.rs` applies it. No mode removes a
 * row outright, and plays and history are only ever added.
 */
export const MODE_EFFECTS: Record<RestoreMode, string> = {
  merge:
    "It adds what your library lacks and keeps what you have. Nothing is deleted.",
  skip: "It adds what's missing and leaves everything you already have untouched. Nothing is deleted.",
  overwrite:
    "The backup's statuses, scores and notes replace yours, and a score or note the backup doesn't have is cleared. Entries and lists follow the backup's Trash: one it has deleted moves to your Trash (restore it from there), and one it has kept comes back out. Plays and history are only added.",
};

export const STATUS_LABELS: Record<ImportStatus, string> = {
  pending: "Queued",
  running: "Matching",
  planned: "Ready to review",
  adopted: "Adopted",
  discarded: "Discarded",
  failed: "Failed",
};

/** Whether the worker is still reading the import. */
export function isActive(status: ImportStatus): boolean {
  return status === "pending" || status === "running";
}

/** What the file calls a row. */
export function rowLabel(item: ImportItem): string {
  return item.source?.title ?? `Row ${item.row}`;
}

/**
 * Where a row is in the file, by the numbers the file itself gives its rows
 * when it does: "Row 3", or "Rows 16 and 17" for one it lists twice.
 */
export function rowPlace(item: ImportItem): string {
  const numbers = item.source?.numbers ?? [];
  if (numbers.length < 2) return `Row ${numbers[0] ?? item.row}`;
  return `Rows ${numbers.slice(0, -1).join(", ")} and ${numbers.at(-1)}`;
}

/** Rows with no title: to be given one, or set aside. */
export function undecidedRows(items: readonly ImportItem[]): ImportItem[] {
  return items.filter(
    (item) => item.outcome === "unmatched" || item.outcome === "failed",
  );
}

export function setAsideRows(items: readonly ImportItem[]): ImportItem[] {
  return items.filter((item) => item.outcome === "set_aside");
}

/**
 * Rows whose title is a judgement: found by its name rather than by an id.
 * The server only takes one at its auto-match score or above (`AUTO_MATCH`,
 * 0.88, in `core/src/import_export/import/matching.rs`), and gives a match
 * by id or by hand a confidence of 1.
 */
export function unsureRows(items: readonly ImportItem[]): ImportItem[] {
  return items.filter((item) => item.confidence != null && item.confidence < 1);
}

export function percent(confidence: number): string {
  return `${Math.round(confidence * 100)}%`;
}
