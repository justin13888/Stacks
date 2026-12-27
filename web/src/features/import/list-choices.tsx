import type {
  ImportDetail,
  ImportItem,
  ImportList,
  ImportListChoice,
} from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { plural } from "./plan-words";
import { rowLabel } from "./sources";
import type { PlanActions } from "./use-plan";

export const LIST_LABELS: Record<ImportList, string> = {
  undecided: "Undecided",
  not_interested: "Not Interested",
};

const CHOICES: readonly [ImportListChoice, string][] = [
  ["planning", "Add as planned"],
  ["blocklist", "Add to blocklist"],
  ["set_aside", "Set aside"],
];

/**
 * What a MyDramaList list leaves open for many rows at once: what the titles
 * on its lists that Stacks has no status for become, asked once a list, and
 * whether the titles it calls completed with no episode watched were watched.
 * Nothing for an import with neither.
 */
export function ListChoices({
  detail,
  actions,
}: {
  detail: ImportDetail;
  actions?: PlanActions;
}) {
  return (
    <>
      {detail.lists.length > 0 && (
        <section
          aria-label="Lists with no status"
          className="flex flex-col gap-3"
        >
          <h3 className="font-semibold text-fg">
            Lists Stacks has no status for
          </h3>
          {detail.lists.map(({ list, rows, choice }) => (
            <fieldset key={list} className="flex flex-wrap items-center gap-2">
              <legend className="mb-1 text-sm text-fg">
                {LIST_LABELS[list]}:{" "}
                {plural(rows.length, "title becomes", "titles become")}
              </legend>
              {CHOICES.map(([value, label]) => (
                <Button
                  key={value}
                  size="sm"
                  variant={choice === value ? "primary" : "secondary"}
                  aria-pressed={choice === value}
                  disabled={!actions || actions.busy || choice === value}
                  onClick={() =>
                    actions?.decide({
                      action: "place_list",
                      list,
                      choice: value,
                    })
                  }
                >
                  {label}
                </Button>
              ))}
            </fieldset>
          ))}
        </section>
      )}
      {actions && <NoneWatched items={detail.items} actions={actions} />}
    </>
  );
}

/** Every title completed with nothing watched, and one control for them. */
function NoneWatched({
  items,
  actions,
}: {
  items: readonly ImportItem[];
  actions: PlanActions;
}) {
  const rows = items.filter((item) => item.outcome === "matched");
  const none = rows.filter((item) => item.episode_note === "none_watched");
  const marked = rows.filter((item) => item.episode_note === "marked_watched");
  if (none.length + marked.length === 0) return null;
  const mark = (watched: boolean) =>
    actions.decide({ action: "mark_watched", watched });
  return (
    <section
      aria-label="Completed with nothing watched"
      className="flex flex-wrap items-center gap-3 rounded-lg border border-line p-3 text-sm"
    >
      <p className="min-w-0 flex-1 text-fg">
        {none.length > 0
          ? `${plural(none.length, "title is", "titles are")} completed with no episodes watched. The status is kept and no episodes are logged.`
          : `Every episode of ${plural(marked.length, "title", "titles")} completed with none watched is logged.`}
      </p>
      {none.length > 0 && (
        <Button size="sm" disabled={actions.busy} onClick={() => mark(true)}>
          Mark all {none.length} watched
        </Button>
      )}
      {marked.length > 0 && (
        <Button
          size="sm"
          variant="secondary"
          disabled={actions.busy}
          onClick={() => mark(false)}
        >
          Undo for {marked.length}
        </Button>
      )}
    </section>
  );
}

/** Why a row logs other episodes than the file counts. */
export function EpisodeNote({
  item,
  actions,
}: {
  item: ImportItem;
  actions?: PlanActions;
}) {
  const { episode_note: note, source } = item;
  if (!note) return null;
  if (note === "later_season" || note === "first_season") {
    const first = note === "first_season";
    return (
      <div className="flex flex-wrap items-center gap-2 text-sm text-fg-muted">
        <span>
          {first
            ? "This looked like a later season; you said it is the first, so its episodes count as season 1's."
            : "This looks like a later season of the title."}
          {!first && source?.watched
            ? ` The ${plural(source.watched, "episode", "episodes")} the file counts as watched won't be logged as season 1's: log them on the title's page.`
            : ""}
        </span>
        {actions && (
          <Button
            size="sm"
            variant="ghost"
            aria-label={`${first ? "Don't take" : "Take"} ${rowLabel(item)} as the first season`}
            disabled={actions.busy}
            onClick={() =>
              actions.decide({
                action: "first_season",
                rows: [item.row],
                first: !first,
              })
            }
          >
            {first ? "Undo" : "It's the first season"}
          </Button>
        )}
      </div>
    );
  }
  const marked = note === "marked_watched";
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm text-fg-muted">
      <span>
        {marked
          ? "The file counts no episodes watched; you marked them all watched."
          : "Completed, but the file counts no episodes watched, so none are logged."}
      </span>
      {actions && (
        <Button
          size="sm"
          variant="ghost"
          aria-label={`${marked ? "Don't mark" : "Mark"} ${rowLabel(item)} watched`}
          disabled={actions.busy}
          onClick={() =>
            actions.decide({
              action: "mark_watched",
              rows: [item.row],
              watched: !marked,
            })
          }
        >
          {marked ? "Undo" : "Mark watched"}
        </Button>
      )}
    </div>
  );
}
