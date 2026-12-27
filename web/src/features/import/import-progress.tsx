import { ArrowLeft } from "lucide-react";
import { useGetImport } from "@/api/imports/imports";
import type { ImportCounts, ImportDetail, MetadataSource } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { ErrorState } from "@/components/ui/error-state";
import { Skeleton } from "@/components/ui/skeleton";
import { formatInstant, formatTime, humanizeMinutes } from "@/lib/format";
import { ImportFindings } from "./import-findings";
import { IMPORT_STEPS, Steps } from "./import-wizard";
import { PlanReview } from "./plan-review";
import { isActive, SOURCE_LABELS, STATUS_LABELS } from "./sources";
import { usePlan } from "./use-plan";

/** How often a running import is read again. */
export const POLL_MS = 2000;

const COUNT_LABELS: readonly [keyof ImportCounts, string][] = [
  ["matched", "Matched"],
  ["applied", "Applied"],
  ["unmatched", "Unmatched"],
  ["failed", "Failed"],
  ["set_aside", "Set aside"],
  ["pending_retry", "Waiting to retry"],
];

/**
 * Steps 2 and 3 of an import: its progress while the worker matches it (the
 * import named by the 202's `Location`, polled until it settles), then its
 * plan, to go over and adopt.
 */
export function ImportProgress({
  importId,
  onClose,
}: {
  importId: string;
  onClose: () => void;
}) {
  const detail = useGetImport(importId, {
    query: {
      // A failed read (a stale `?import=` id answers 404) stops the polling;
      // the error's Retry starts it again.
      refetchInterval: (query) =>
        query.state.status === "error" ||
        (query.state.data && !isActive(query.state.data.status))
          ? false
          : POLL_MS,
    },
  });

  let body: React.ReactNode;
  if (detail.isPending) body = <Skeleton className="h-40" />;
  else if (detail.isError)
    body = (
      <ErrorState error={detail.error} onRetry={() => void detail.refetch()} />
    );
  else body = <ImportBody detail={detail.data} />;

  return (
    <div className="flex flex-col gap-4">
      <Button
        variant="ghost"
        size="sm"
        className="self-start"
        onClick={onClose}
      >
        <ArrowLeft aria-hidden className="size-4" />
        New import
      </Button>
      {body}
    </div>
  );
}

function ImportBody({ detail }: { detail: ImportDetail }) {
  const active = isActive(detail.status);
  const actions = usePlan(detail.id);
  const { counts } = detail;
  const done =
    counts.matched +
    counts.applied +
    counts.set_aside +
    counts.unmatched +
    counts.failed;
  return (
    <>
      <Steps labels={IMPORT_STEPS} current={active ? 1 : 2} />
      <div className="flex flex-col gap-1">
        <h3 className="font-semibold text-fg">
          {SOURCE_LABELS[detail.source]}
          {detail.filename ? `: ${detail.filename}` : ""}
        </h3>
        <p className="text-sm text-fg-muted">
          {STATUS_LABELS[detail.status]} · started{" "}
          {formatInstant(detail.started_at ?? detail.created_at)}
          {detail.completed_at
            ? ` · settled ${formatInstant(detail.completed_at)}`
            : ""}
        </p>
      </div>
      {active && (
        <div className="flex flex-col gap-1.5">
          <progress
            aria-label="Import progress"
            max={Math.max(counts.total, 1)}
            value={counts.total ? done : undefined}
            className="h-2 w-full accent-(--color-accent)"
          />
          <p className="text-sm text-fg-muted" aria-live="polite">
            {counts.total
              ? `${done} of ${counts.total} rows read`
              : "Reading the file…"}
          </p>
          <Pace detail={detail} />
        </div>
      )}
      {detail.status === "failed" && (
        <p role="alert" className="text-sm text-danger">
          The import failed{detail.error ? `: ${detail.error}` : "."}
        </p>
      )}
      <dl
        aria-label="Import summary"
        className="grid grid-cols-2 gap-3 sm:grid-cols-3"
      >
        {COUNT_LABELS.map(([key, label]) => (
          <div key={key} className="rounded-lg border border-line p-3">
            <dt className="text-xs text-fg-muted">{label}</dt>
            <dd className="text-xl font-semibold tabular-nums text-fg">
              {counts[key]}
            </dd>
          </div>
        ))}
      </dl>
      <ImportFindings
        detail={detail}
        actions={detail.status === "planned" ? actions : undefined}
      />
      {!active && <PlanReview detail={detail} actions={actions} />}
    </>
  );
}

const PROVIDER_LABELS: Record<MetadataSource, string> = {
  tmdb: "TMDB",
  anilist: "AniList",
};

/** What an unfinished import waits for, and how long it may still take. */
function Pace({ detail }: { detail: ImportDetail }) {
  const { progress } = detail;
  const waiting = progress?.waiting;
  const pace = progress?.rows_per_minute;
  const left = progress?.seconds_left;
  return (
    <>
      {waiting ? (
        <p role="status" className="text-sm text-fg">
          Waiting for {PROVIDER_LABELS[waiting.provider]}'s limit, continues at{" "}
          {formatTime(waiting.until)}
        </p>
      ) : (
        detail.status === "pending" &&
        detail.error && (
          <p role="status" className="text-sm text-fg">
            {detail.error}
          </p>
        )
      )}
      {pace != null && left != null && (
        <p className="text-sm text-fg-muted">
          About {pace < 1 ? "one row every few minutes" : rows(pace)}, roughly{" "}
          {humanizeMinutes(Math.max(left / 60, 1))} left
        </p>
      )}
    </>
  );
}

function rows(perMinute: number): string {
  const n = Math.round(perMinute);
  return `${n} ${n === 1 ? "row" : "rows"} a minute`;
}
