// How a plan reads in words: its fields, their values, and what adopting a
// row comes to.

import type {
  ImportField,
  ImportItem,
  ImportPlan,
  ImportValues,
  MatchMethod,
  RunDate,
} from "@/api/schemas";
import { STATUS_LABELS } from "@/components/ui/status-badge";
import { formatDay } from "@/lib/format";
import { formatScore, type ScoreFormat } from "@/lib/score-format";
import { percent } from "./sources";

export const FIELD_LABELS: Record<ImportField, string> = {
  trash: "In your trash",
  status: "Status",
  score: "Score",
  favourite: "Favourite",
  notes: "Notes",
  started: "Started",
  completed: "Finished",
  runs: "Times watched",
  episodes: "Watched",
  tags: "Tags",
  blocklist: "Blocklist",
};

const METHODS: Record<MatchMethod, string> = {
  catalog_link: "by a known link to its id",
  earlier_import: "as in your earlier import",
  tmdb_id: "by its TMDB id",
  mal_link: "by AniList's link to its MyAnimeList id",
  title: "by its name",
  hand: "by you",
};

/**
 * How a row was matched, and how sure that is, e.g. "matched by its name, 91%
 * sure". Empty for a row matched before Stacks kept how.
 */
export function describeMatch(item: ImportItem): string {
  if (!item.match_method) return "";
  const how = `matched ${METHODS[item.match_method]}`;
  const sure =
    item.confidence != null && item.confidence < 1
      ? `${percent(item.confidence)} sure`
      : null;
  return [how, sure].filter(Boolean).join(", ");
}

function formatDate({ date, precision }: RunDate): string {
  return formatDay(date, {
    year: "numeric",
    ...(precision === "year" ? {} : { month: "short" }),
    ...(precision === "day" ? { day: "numeric" } : {}),
  });
}

export function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** One side's value of a field; `null` when that side says nothing. */
export function describeValue(
  field: ImportField,
  values: ImportValues | null | undefined,
  { format, movie }: { format: ScoreFormat; movie: boolean },
): string | null {
  if (!values) return null;
  switch (field) {
    case "trash":
    case "blocklist":
      return null;
    case "status":
      return values.status ? STATUS_LABELS[values.status] : null;
    case "score":
      return values.score == null ? null : formatScore(values.score, format);
    case "favourite":
      return values.favourite == null ? null : values.favourite ? "Yes" : "No";
    case "notes":
      return values.notes || null;
    case "started":
      return values.started ? formatDate(values.started) : null;
    case "completed":
      return values.completed ? formatDate(values.completed) : null;
    case "runs":
      return values.runs ? plural(values.runs, "time", "times") : null;
    case "episodes":
      if (!values.episodes) return null;
      return movie ? "Yes" : plural(values.episodes, "episode", "episodes");
    case "tags":
      return values.tags.length ? values.tags.join(", ") : null;
  }
}

/** How much of a `YYYY-MM-DD` date each precision knows. */
const KNOWN = { year: 4, month: 7, day: 10 } as const;

/**
 * Whether a watch would finish before it starts: compared only as far as the
 * coarser of the two dates knows, as the server's `RunDate::is_before` does.
 */
function reversed(start?: RunDate | null, end?: RunDate | null): boolean {
  if (!start || !end) return false;
  const known = Math.min(KNOWN[start.precision], KNOWN[end.precision]);
  return end.date.slice(0, known) < start.date.slice(0, known);
}

/**
 * Whether a date of the file is left out because the first watch would then
 * finish before it starts, which the server never lets a plan do.
 */
export function datesClash({ fields, file, result }: ImportPlan): boolean {
  return fields.some(
    ({ field, using }) =>
      using === "library" &&
      ((field === "started" &&
        reversed(file.started, result.completed ?? file.completed)) ||
        (field === "completed" &&
          reversed(result.started ?? file.started, file.completed))),
  );
}

/** The fields a row's one line names, in order; `plays` says the episodes. */
const IN_SHORT: readonly ImportField[] = [
  "status",
  "score",
  "runs",
  "started",
  "completed",
  "tags",
  "favourite",
  "notes",
];

/** What adopting a row does, or, once it is adopted, what it did. */
export function describePlan(
  plan: ImportPlan,
  options: { format: ScoreFormat; movie: boolean; adopted: boolean },
): string {
  const { adopted, movie } = options;
  if (plan.effect === "left_in_trash") {
    return adopted
      ? "Left in your trash, unchanged."
      : "Stays in your trash, unchanged.";
  }
  if (plan.effect === "unchanged") {
    return adopted
      ? "Nothing changed: your library had it all."
      : "Nothing changes.";
  }
  if (plan.effect === "blocklisted") {
    return adopted
      ? "Put on your blocklist. Your library was left as it was."
      : "Goes on your blocklist. Your library stays as it is.";
  }
  const verb = {
    added: adopted ? "Added to your library" : "Joins your library",
    restored: adopted
      ? "Taken out of your trash"
      : "Comes back from your trash",
    changed: adopted ? "Changed in your library" : "Changes in your library",
  }[plan.effect];
  const values = IN_SHORT.map((field) => {
    const value = describeValue(field, plan.result, options);
    if (!value) return null;
    // A title already in the library: only what adopting changes about it.
    if (
      plan.effect === "changed" &&
      value === describeValue(field, plan.library, options)
    ) {
      return null;
    }
    if (field === "status") return value;
    if (field === "favourite") {
      return plan.result.favourite ? "a favourite" : null;
    }
    if (field === "notes") return `notes “${value}”`;
    if (field === "runs") {
      return (plan.result.runs ?? 0) > 1 ? `watched ${value}` : null;
    }
    return `${FIELD_LABELS[field].toLowerCase()} ${value}`;
  });
  const logged = plan.plays
    ? movie
      ? "logged as watched"
      : `${plural(plan.plays, "episode", "episodes")} logged`
    : null;
  const said = [...values, logged].filter(Boolean).join(" · ");
  return said ? `${verb}: ${said}.` : `${verb}.`;
}
