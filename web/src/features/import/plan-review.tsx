import { useState } from "react";
import type { ImportDetail, ImportItem } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { formatInstant, formatTime } from "@/lib/format";
import { ListChoices } from "./list-choices";
import { MatchResolution } from "./match-resolution";
import { PlanRow } from "./plan-row";
import { plural } from "./plan-words";
import { rowLabel, rowPlace, unsureRows } from "./sources";
import type { PlanActions } from "./use-plan";

/** How many planned rows show at once; a list can hold thousands. */
export const ROWS_SHOWN = 50;

/**
 * An import's plan, gone over before it is adopted: rows that need a title,
 * rows that share one, then every row with what adopting it does.
 */
export function PlanReview({
  detail,
  actions,
}: {
  detail: ImportDetail;
  actions: PlanActions;
}) {
  const open = detail.status === "planned";
  const refreshed = detail.items.filter((item) => item.plan?.refreshed);
  return (
    <>
      {open && <Snapshot detail={detail} />}
      {open && refreshed.length > 0 && (
        <p
          role="status"
          className="rounded-md border border-warning/40 p-3 text-sm text-fg"
        >
          Your library changed after this plan was made, so nothing was applied.{" "}
          {plural(refreshed.length, "title was", "titles were")} compared again.
          Look {refreshed.length === 1 ? "it" : "them"} over, then adopt.
        </p>
      )}
      <ListChoices detail={detail} actions={open ? actions : undefined} />
      <MatchResolution detail={detail} actions={open ? actions : undefined} />
      {open && <SameTitle detail={detail} actions={actions} />}
      <PlannedRows detail={detail} actions={open ? actions : undefined} />
      {open && <Adopt detail={detail} actions={actions} />}
    </>
  );
}

/** That this is a plan, and which library it was compared with. */
function Snapshot({ detail }: { detail: ImportDetail }) {
  const taken = detail.items
    .flatMap((item) => item.plan?.planned_at ?? [])
    .sort()[0];
  return (
    <p className="text-sm text-fg-muted">
      Nothing has changed yet: this is what adopting the import would do. Where
      your library and the file disagree, your library wins unless you choose
      the file.
      {taken &&
        ` Compared with your library as it was on ${formatInstant(taken)} at ${formatTime(taken)}.`}
    </p>
  );
}

/** Rows of one title: only one of them can be adopted. */
function SameTitle({
  detail,
  actions,
}: {
  detail: ImportDetail;
  actions: PlanActions;
}) {
  const groups = detail.readiness.same_title;
  if (groups.length === 0) return null;
  const byRow = new Map(detail.items.map((item) => [item.row, item]));
  return (
    <section
      aria-label="Rows with the same title"
      className="flex flex-col gap-3"
    >
      <h3 className="font-semibold text-fg">
        {plural(groups.length, "title has", "titles have")} more than one row
      </h3>
      <p className="text-sm text-fg-muted">
        Choose the row to use; the others are set aside. If one of them is
        another title, correct it below instead.
      </p>
      {groups.map((rows) => (
        <ul
          key={rows.join()}
          className="flex flex-col divide-y divide-line rounded-lg border border-line px-3"
        >
          {rows
            .flatMap((row) => byRow.get(row) ?? [])
            .map((item) => (
              <li
                key={item.row}
                className="flex flex-wrap items-center gap-3 py-2 text-sm"
              >
                <span className="min-w-0 flex-1 text-fg">
                  {rowPlace(item)}: “{rowLabel(item)}”
                  {item.source?.source_id && (
                    <span className="text-xs text-fg-muted">
                      {" "}
                      {item.source.source_id}
                    </span>
                  )}
                </span>
                <Button
                  size="sm"
                  variant="secondary"
                  aria-label={`Use row ${item.row}, ${rowLabel(item)}`}
                  disabled={actions.busy}
                  onClick={() =>
                    actions.decide({
                      action: "set_aside",
                      rows: rows.filter((other) => other !== item.row),
                    })
                  }
                >
                  Use this row
                </Button>
              </li>
            ))}
        </ul>
      ))}
    </section>
  );
}

const hasConflict = (item: ImportItem) =>
  item.plan?.fields.some((field) => field.conflict) ?? false;

type Show = "conflicts" | "unsure" | "all";

/** Every row with a title, and the choices for many of them at once. */
function PlannedRows({
  detail,
  actions,
}: {
  detail: ImportDetail;
  actions?: PlanActions;
}) {
  const rows = detail.items.filter(
    (item) => item.outcome === "matched" || item.outcome === "applied",
  );
  const lists: Record<Show, ImportItem[]> = {
    conflicts: rows.filter(hasConflict),
    unsure: unsureRows(rows),
    all: rows,
  };
  const [chosen, setChosen] = useState<Show>("all");
  const [shown, setShown] = useState(ROWS_SHOWN);
  // Settling the last row of a list goes back to all of them.
  const show = lists[chosen].length > 0 ? chosen : "all";
  if (rows.length === 0) return null;
  const labels: Record<Show, string> = {
    all: `All ${rows.length}`,
    conflicts: plural(lists.conflicts.length, "conflict", "conflicts"),
    unsure: `${lists.unsure.length} worth a check`,
  };
  const visible = lists[show].slice(0, shown);
  return (
    <section aria-label="Planned rows" className="flex flex-col gap-3">
      <h3 className="font-semibold text-fg">
        {actions ? "What adopting does" : "What was planned"}
      </h3>
      <fieldset className="flex flex-wrap gap-2">
        <legend className="sr-only">Show</legend>
        {(["all", "conflicts", "unsure"] as const)
          .filter((key) => key === "all" || lists[key].length > 0)
          .map((key) => (
            <Button
              key={key}
              size="sm"
              variant={show === key ? "primary" : "secondary"}
              aria-pressed={show === key}
              onClick={() => {
                setChosen(key);
                setShown(ROWS_SHOWN);
              }}
            >
              {labels[key]}
            </Button>
          ))}
      </fieldset>
      {actions && lists.conflicts.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 text-sm text-fg-muted">
          For every row:
          <Button
            size="sm"
            variant="ghost"
            disabled={actions.busy}
            onClick={() => actions.decide({ action: "use", side: "file" })}
          >
            Use the file for everything
          </Button>
          <Button
            size="sm"
            variant="ghost"
            disabled={actions.busy}
            onClick={() => actions.decide({ action: "reset" })}
          >
            Undo all choices
          </Button>
        </div>
      )}
      <ul className="flex flex-col gap-3">
        {visible.map((item) => (
          <PlanRow
            key={item.row}
            importId={detail.id}
            item={item}
            actions={actions}
          />
        ))}
      </ul>
      {lists[show].length > visible.length && (
        <Button
          variant="secondary"
          size="sm"
          className="self-start"
          onClick={() => setShown((n) => n + ROWS_SHOWN)}
        >
          Show more ({lists[show].length - visible.length} left)
        </Button>
      )}
    </section>
  );
}

/** What is left to decide, then the button that applies the plan. */
function Adopt({
  detail,
  actions,
}: {
  detail: ImportDetail;
  actions: PlanActions;
}) {
  const [discarding, setDiscarding] = useState(false);
  const { undecided, same_title, unplaced, unacknowledged, ready } =
    detail.readiness;
  const left = [
    undecided.length &&
      `${plural(undecided.length, "row needs", "rows need")} a title, or to be set aside`,
    same_title.length &&
      `${plural(same_title.length, "title has", "titles have")} more than one row`,
    unplaced.length &&
      `${plural(unplaced.length, "list", "lists")} to choose for`,
    unacknowledged &&
      `${plural(unacknowledged, "unexpected part", "unexpected parts")} of the file to acknowledge`,
  ].filter(Boolean);
  return (
    <section
      aria-label="Adopt this import"
      className="flex flex-col gap-3 rounded-lg border border-line p-4"
    >
      {ready ? (
        <p className="text-sm text-fg">
          Everything is settled. Adopting applies the whole plan at once.
        </p>
      ) : (
        <div className="text-sm text-fg">
          Before you can adopt:
          <ul className="ml-5 list-disc text-fg-muted">
            {left.map((what) => (
              <li key={String(what)}>{what}</li>
            ))}
          </ul>
        </div>
      )}
      <div className="flex flex-wrap gap-2">
        <Button
          disabled={!ready || actions.busy}
          loading={actions.adopting}
          onClick={actions.adopt}
        >
          Adopt import
        </Button>
        <Button
          variant="ghost"
          disabled={actions.busy}
          onClick={() => setDiscarding(true)}
        >
          Discard
        </Button>
      </div>
      <ConfirmDialog
        open={discarding}
        onOpenChange={setDiscarding}
        title="Discard this import?"
        description="Your library stays as it is. The import stays in your history, but its plan can't be adopted any more: you would upload the file again."
        confirmLabel="Discard import"
        onConfirm={() => {
          setDiscarding(false);
          actions.discard();
        }}
      />
    </section>
  );
}
