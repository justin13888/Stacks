import { CircleCheck, Search } from "lucide-react";
import { useState } from "react";
import type { ImportDetail, ImportItem, TitleRef } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { Poster } from "@/components/ui/poster";
import { RowFindings } from "./import-findings";
import {
  percent,
  rowLabel,
  rowPlace,
  setAsideRows,
  undecidedRows,
} from "./sources";
import { TitleSearch } from "./title-search";
import type { PlanActions } from "./use-plan";

/**
 * Each row without a title, with what the file says about it and the titles
 * it might be: it is given one of those, or a title found by search, or set
 * aside, one by one or all at once. A row set aside stays listed, and can be
 * taken back.
 */
export function MatchResolution({
  detail,
  actions,
}: {
  detail: ImportDetail;
  actions?: PlanActions;
}) {
  const [showAside, setShowAside] = useState(false);
  const undecided = undecidedRows(detail.items);
  const aside = setAsideRows(detail.items);
  if (undecided.length === 0 && aside.length === 0) {
    if (detail.items.length === 0) return null;
    return (
      <p className="flex items-center gap-2 text-sm text-fg">
        <CircleCheck aria-hidden className="size-4 text-success" />
        Every row found its title.
      </p>
    );
  }
  return (
    <section aria-label="Rows without a title" className="flex flex-col gap-3">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h3 className="font-semibold text-fg">
          {undecided.length === 0
            ? "No rows need a title"
            : `${undecided.length} ${undecided.length === 1 ? "row needs" : "rows need"} a title`}
        </h3>
        {actions && undecided.length > 1 && (
          <Button
            variant="secondary"
            size="sm"
            disabled={actions.busy}
            onClick={() => actions.decide({ action: "set_aside" })}
          >
            Set all {undecided.length} aside
          </Button>
        )}
      </div>
      <ul className="flex flex-col gap-3">
        {undecided.map((item) => (
          <UndecidedRow
            key={item.row}
            importId={detail.id}
            item={item}
            actions={actions}
          />
        ))}
      </ul>
      {aside.length > 0 && (
        <>
          <Button
            variant="ghost"
            size="sm"
            className="self-start"
            aria-expanded={showAside}
            onClick={() => setShowAside((shown) => !shown)}
          >
            {showAside ? "Hide" : "Show"} {aside.length} set aside
          </Button>
          {showAside && <SetAsideRows rows={aside} actions={actions} />}
        </>
      )}
    </section>
  );
}

/** Rows left out: they stay out of the library. */
function SetAsideRows({
  rows,
  actions,
}: {
  rows: ImportItem[];
  actions?: PlanActions;
}) {
  return (
    <ul
      aria-label="Rows set aside"
      className="flex flex-col divide-y divide-line text-sm"
    >
      {rows.map((item) => (
        <li key={item.row} className="flex flex-wrap items-center gap-3 py-2">
          <span className="min-w-0 flex-1 text-fg">
            {rowPlace(item)}: {rowLabel(item)}
          </span>
          {actions && (
            <Button
              variant="ghost"
              size="sm"
              aria-label={`Include ${rowLabel(item)} again`}
              disabled={actions.busy}
              onClick={() =>
                actions.decide({ action: "include", rows: [item.row] })
              }
            >
              Include again
            </Button>
          )}
        </li>
      ))}
    </ul>
  );
}

function RawValues({ item }: { item: ImportItem }) {
  const source = item.source;
  const values: [string, string | number | null | undefined][] = [
    ["In the file", source?.numbers.length ? rowPlace(item) : null],
    ["Title", source?.title],
    ["Id", source?.source_id],
    ["Kind", source?.kind],
    ["Year", source?.year],
    ["Country", source?.country],
    ["Episodes", source?.episodes],
  ];
  return (
    <dl className="flex flex-wrap gap-x-4 gap-y-1 text-xs">
      {values
        .filter(([, value]) => value != null && value !== "")
        .map(([label, value]) => (
          <div key={label} className="flex gap-1">
            <dt className="text-fg-muted">{label}</dt>
            <dd className="text-fg">{value}</dd>
          </div>
        ))}
    </dl>
  );
}

function UndecidedRow({
  importId,
  item,
  actions,
}: {
  importId: string;
  item: ImportItem;
  actions?: PlanActions;
}) {
  const label = rowLabel(item);
  return (
    <li
      aria-label={label}
      className="flex flex-col gap-3 rounded-lg border border-line p-3"
    >
      <div className="flex flex-col gap-1">
        <span className="font-medium text-fg">{label}</span>
        <RawValues item={item} />
        {item.error && (
          <span className="text-xs text-fg-muted">{item.error}</span>
        )}
      </div>
      <RowFindings importId={importId} item={item} actions={actions} />
      {actions && (
        <>
          <TitleChoices item={item} actions={actions} />
          <Button
            variant="ghost"
            size="sm"
            className="self-start"
            aria-label={`Set ${label} aside`}
            disabled={actions.busy}
            onClick={() =>
              actions.decide({ action: "set_aside", rows: [item.row] })
            }
          >
            Set aside
          </Button>
        </>
      )}
    </li>
  );
}

/** The titles a row might be, other than the `current` one, and a search. */
export function TitleChoices({
  item,
  current,
  actions,
}: {
  item: ImportItem;
  current?: TitleRef;
  actions: PlanActions;
}) {
  // Search opens on request: opening it for every row without candidates
  // would send one catalog search per row at once.
  const [searching, setSearching] = useState(false);
  const label = rowLabel(item);
  const candidates = item.candidates.filter(
    (candidate) => candidate.title !== current,
  );
  return (
    <>
      {candidates.length > 0 && (
        <ul
          aria-label={`Candidates for ${label}`}
          className="flex flex-col gap-2"
        >
          {candidates.map((candidate) => (
            <li
              key={candidate.title}
              className="flex flex-wrap items-center gap-3 rounded-md bg-surface-sunken px-3 py-2 text-sm"
            >
              <Poster
                src={candidate.poster_url}
                title={candidate.name}
                size="xs"
              />
              <span className="min-w-0 flex-1">
                <span className="font-medium text-fg">{candidate.name}</span>{" "}
                <span className="text-xs text-fg-muted">
                  {[
                    candidate.year,
                    candidate.kind === "movie" ? "Movie" : "Show",
                  ]
                    .filter(Boolean)
                    .join(" · ")}{" "}
                  · {percent(candidate.confidence)} match
                </span>
              </span>
              <Button
                size="sm"
                aria-label={`Use ${candidate.name} for ${label}`}
                disabled={actions.busy}
                onClick={() => actions.match(item.row, candidate.title)}
              >
                Use this
              </Button>
            </li>
          ))}
        </ul>
      )}
      {searching ? (
        <TitleSearch
          label={`Search for ${label}`}
          initial={item.source?.title ?? ""}
          onSelect={(title) => actions.match(item.row, title.ref)}
        />
      ) : (
        <Button
          variant="secondary"
          size="sm"
          className="self-start"
          onClick={() => setSearching(true)}
        >
          <Search aria-hidden className="size-4" />
          {current ? "Search for another title" : "Search"}
        </Button>
      )}
    </>
  );
}
