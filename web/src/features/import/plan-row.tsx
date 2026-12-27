import { Link } from "@tanstack/react-router";
import { Check, Search } from "lucide-react";
import { useState } from "react";
import type {
  ImportField,
  ImportFieldPlan,
  ImportItem,
  ImportPlan,
  ImportSide,
} from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { Poster } from "@/components/ui/poster";
import { displayTitle, usePreferences } from "@/features/titles/preferences";
import { cn } from "@/lib/cn";
import { RowFindings } from "./import-findings";
import { EpisodeNote, LIST_LABELS } from "./list-choices";
import { TitleChoices } from "./match-resolution";
import {
  datesClash,
  describeMatch,
  describePlan,
  describeValue,
  FIELD_LABELS,
} from "./plan-words";
import { rowLabel, rowPlace } from "./sources";
import type { PlanActions } from "./use-plan";

/**
 * A row with a title: what it was matched to and how, what adopting it does,
 * for each field the file differs on, both values with the one that will be
 * used, and the parts of the row Stacks did not keep. `actions` are left out
 * once the plan is settled.
 */
export function PlanRow({
  importId,
  item,
  actions,
}: {
  importId: string;
  item: ImportItem;
  actions?: PlanActions;
}) {
  const { score_format, title_language } = usePreferences();
  const [choosing, setChoosing] = useState(false);
  const label = rowLabel(item);
  const { plan, title } = item;
  const movie = title?.kind === "movie";
  const words = { format: score_format, movie };
  const name = title ? displayTitle(title, title_language) : label;
  return (
    <li
      aria-label={label}
      className="flex flex-col gap-3 rounded-lg border border-line p-3"
    >
      <div className="flex gap-3">
        <Poster src={title?.poster_url} title={name} size="xs" />
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex flex-wrap items-baseline gap-x-2">
            {title ? (
              <Link
                to="/titles/$ref"
                params={{ ref: title.ref }}
                className="font-medium text-fg hover:underline"
              >
                {name}
              </Link>
            ) : (
              <span className="font-medium text-fg">{label}</span>
            )}
            {actions && plan?.refreshed && (
              <span className="rounded-full bg-warning/15 px-2 text-xs text-fg">
                Compared again
              </span>
            )}
          </span>
          <span className="text-xs text-fg-muted">
            {[`${rowPlace(item)}: “${label}”`, describeMatch(item)]
              .filter(Boolean)
              .join(" · ")}
          </span>
          {plan && (
            <span className="text-sm text-fg">
              {describePlan(plan, { ...words, adopted: !actions })}
            </span>
          )}
        </div>
      </div>
      <EpisodeNote item={item} actions={actions} />
      {actions && !plan && item.source?.list && (
        <p className="text-sm text-fg-muted">
          On your {LIST_LABELS[item.source.list]} list: choose what that list
          becomes, above.
        </p>
      )}
      {plan && plan.fields.length > 0 && (
        <ul
          aria-label={`Differences for ${label}`}
          className="flex flex-col divide-y divide-line rounded-md bg-surface-sunken px-3"
        >
          {plan.fields.map((field) => (
            <FieldChoice
              key={field.field}
              field={field}
              values={(side) => sideWords(plan, side, field.field, words)}
              onChoose={
                actions &&
                ((side) =>
                  actions.decide({
                    action: "use",
                    side,
                    rows: [item.row],
                    fields: [field.field],
                  }))
              }
              disabled={actions?.busy ?? true}
            />
          ))}
        </ul>
      )}
      {actions && plan && datesClash(plan) && (
        <p className="text-xs text-fg-muted">
          Your library's dates are kept: with the file's, the first watch would
          finish before it starts.
        </p>
      )}
      <RowFindings importId={importId} item={item} actions={actions} />
      {actions && choosing && (
        <TitleChoices item={item} current={title?.ref} actions={actions} />
      )}
      {actions && (
        <div className="flex flex-wrap gap-2">
          {plan && plan.fields.length > 1 && (
            <>
              <Button
                variant="secondary"
                size="sm"
                aria-label={`Use the file for ${label}`}
                disabled={actions.busy}
                onClick={() =>
                  actions.decide({
                    action: "use",
                    side: "file",
                    rows: [item.row],
                  })
                }
              >
                Use the file
              </Button>
              <Button
                variant="secondary"
                size="sm"
                aria-label={`Keep my library for ${label}`}
                disabled={actions.busy}
                onClick={() =>
                  actions.decide({
                    action: "use",
                    side: "library",
                    rows: [item.row],
                  })
                }
              >
                Keep my library
              </Button>
            </>
          )}
          <Button
            variant="ghost"
            size="sm"
            aria-expanded={choosing}
            aria-label={`Change the title of ${label}`}
            onClick={() => setChoosing((open) => !open)}
          >
            <Search aria-hidden className="size-4" />
            Wrong title?
          </Button>
          <Button
            variant="ghost"
            size="sm"
            aria-label={`Set ${label} aside`}
            disabled={actions.busy}
            onClick={() =>
              actions.decide({ action: "set_aside", rows: [item.row] })
            }
          >
            Set aside
          </Button>
        </div>
      )}
    </li>
  );
}

function sideWords(
  plan: ImportPlan,
  side: ImportSide,
  field: ImportField,
  words: Parameters<typeof describeValue>[2],
): string {
  if (field === "trash") {
    return side === "library" ? "Leave it there" : "Restore it";
  }
  if (field === "blocklist") {
    return side === "library" ? "Leave it off" : "Block it";
  }
  const values = side === "library" ? plan.library : plan.file;
  return describeValue(field, values, words) ?? "Nothing";
}

const SIDES: readonly [ImportSide, string][] = [
  ["library", "Library"],
  ["file", "File"],
];

/** One field's two values, the used one marked, and pressed to change it. */
function FieldChoice({
  field,
  values,
  onChoose,
  disabled,
}: {
  field: ImportFieldPlan;
  values: (side: ImportSide) => string;
  onChoose?: (side: ImportSide) => void;
  disabled: boolean;
}) {
  const label = FIELD_LABELS[field.field];
  return (
    <li className="flex flex-wrap items-center gap-2 py-2 text-sm">
      <span className="w-28 shrink-0 text-fg-muted">
        {label}
        {field.conflict && <span className="sr-only"> (conflict)</span>}
      </span>
      <div className="flex min-w-0 flex-1 flex-wrap gap-2">
        {SIDES.map(([side, name]) => {
          const used = field.using === side;
          const text = values(side);
          return (
            <button
              key={side}
              type="button"
              aria-pressed={used}
              aria-label={`${label}, ${name.toLowerCase()}: ${text}`}
              disabled={disabled || used || !onChoose}
              onClick={() => onChoose?.(side)}
              className={cn(
                "flex min-w-0 max-w-full items-center gap-1.5 rounded-md border px-2 py-1 text-left text-fg",
                "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring",
                used
                  ? "border-accent bg-accent-soft"
                  : "border-line bg-surface enabled:hover:bg-surface-raised",
              )}
            >
              {used && <Check aria-hidden className="size-3.5 shrink-0" />}
              {field.field !== "trash" && field.field !== "blocklist" && (
                <span className="text-xs text-fg-muted">{name}</span>
              )}
              <span className="line-clamp-2 break-words">{text}</span>
            </button>
          );
        })}
      </div>
    </li>
  );
}
