import { infiniteQueryOptions, useInfiniteQuery } from "@tanstack/react-query";
import { useState } from "react";
import {
  getListImportFindingsQueryKey,
  listImportFindings,
} from "@/api/imports/imports";
import type {
  FindingGroup,
  ImportDetail,
  ImportItem,
  PageImportFinding,
} from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { ErrorState } from "@/components/ui/error-state";
import { Skeleton } from "@/components/ui/skeleton";
import type { PlanActions } from "./use-plan";

const PAGE_SIZE = 50;

/** Which of a file's findings to list: a group's, or a row's. */
type Which = { group: FindingGroup } | { row: number };

/**
 * What a file says is fixed once it is uploaded, so a page never goes stale;
 * acknowledging a part asks for the pages again.
 */
function findingPagesOptions(importId: string, of: Which) {
  return infiniteQueryOptions({
    queryKey: [
      ...getListImportFindingsQueryKey(importId, of),
      "pages",
    ] as const,
    queryFn: ({ pageParam, signal }) =>
      listImportFindings(
        importId,
        { ...of, cursor: pageParam, limit: PAGE_SIZE },
        { signal },
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last: PageImportFinding) =>
      last.next_cursor ?? undefined,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

/**
 * The parts of an import's file Stacks did not keep: what it could not make
 * sense of, open, and what it read but has no place for, folded away.
 * Everything else in the file was used. The unexpected parts have to be
 * acknowledged, one by one or at once, before the import can be adopted.
 */
export function ImportFindings({
  detail,
  actions,
}: {
  detail: ImportDetail;
  actions?: PlanActions;
}) {
  const { findings } = detail;
  if (!findings) return null;
  return (
    <>
      {findings.unexpected > 0 && (
        <section
          aria-label="Unexpected parts of the file"
          className="flex flex-col gap-2 rounded-md border border-warning/40 p-3"
        >
          <h3 className="font-semibold text-fg">
            {parts(findings.unexpected)} of the file couldn't be read
          </h3>
          <p className="text-sm text-fg-muted">
            Stacks doesn't know these fields, or can't read their values. It
            left them out rather than guess.
          </p>
          {actions && detail.readiness.unacknowledged > 0 && (
            <Button
              size="sm"
              className="self-start"
              disabled={actions.busy}
              onClick={() => actions.acknowledge()}
            >
              Acknowledge all {detail.readiness.unacknowledged}
            </Button>
          )}
          <FindingList
            importId={detail.id}
            of={{ group: "unexpected" }}
            actions={actions}
          />
        </section>
      )}
      {findings.no_place > 0 && <NoPlace detail={detail} />}
    </>
  );
}

/** Folded away, and not asked for until it is opened. */
function NoPlace({ detail }: { detail: ImportDetail }) {
  const [opened, setOpened] = useState(false);
  return (
    <details
      className="text-sm"
      onToggle={(event) => event.currentTarget.open && setOpened(true)}
    >
      <summary className="cursor-pointer font-medium text-fg">
        {parts(detail.findings?.no_place ?? 0)} of the file with no place in
        Stacks
      </summary>
      <div className="mt-2 flex flex-col gap-2">
        <p className="text-fg-muted">
          Stacks read these and keeps nothing like them. They stay in the copy
          of the file it stores with the import.
        </p>
        {opened && (
          <FindingList importId={detail.id} of={{ group: "no_place" }} />
        )}
      </div>
    </details>
  );
}

/**
 * The parts of one row Stacks did not keep: how many, and, once opened, each
 * of them. Nothing for a row that was kept whole.
 */
export function RowFindings({
  importId,
  item,
  actions,
}: {
  importId: string;
  item: ImportItem;
  actions?: PlanActions;
}) {
  const [opened, setOpened] = useState(false);
  const { unexpected = 0, no_place = 0 } = item.findings ?? {};
  if (unexpected + no_place === 0) return null;
  const said = [
    unexpected > 0 && `${parts(unexpected)} of this row couldn't be read`,
    no_place > 0 && `${parts(no_place)} of this row with no place in Stacks`,
  ];
  return (
    <details
      className="text-sm"
      onToggle={(event) => event.currentTarget.open && setOpened(true)}
    >
      <summary className="cursor-pointer text-fg-muted">
        {said.filter(Boolean).join(" · ")}
      </summary>
      {opened && (
        <FindingList
          importId={importId}
          of={{ row: item.row }}
          actions={actions}
        />
      )}
    </details>
  );
}

function parts(n: number): string {
  return `${n} ${n === 1 ? "part" : "parts"}`;
}

function FindingList({
  importId,
  of,
  actions,
}: {
  importId: string;
  of: Which;
  actions?: PlanActions;
}) {
  const pages = useInfiniteQuery(findingPagesOptions(importId, of));
  if (pages.isPending) return <Skeleton className="h-20" />;
  if (pages.isError)
    return (
      <ErrorState error={pages.error} onRetry={() => void pages.refetch()} />
    );
  const findings = pages.data.pages.flatMap((page) => page.items);
  return (
    <>
      <ul className="flex flex-col divide-y divide-line text-sm">
        {findings.map((finding) => (
          <li
            key={finding.number}
            className="flex min-w-0 flex-col gap-0.5 py-2"
          >
            <span className="text-xs text-fg-muted">
              {finding.row == null ? "The file itself" : `Row ${finding.row}`}
              {" · "}
              <code className="break-all">{finding.path}</code>
            </span>
            <code className="line-clamp-4 break-all text-fg">
              {finding.value === "" ? "(empty)" : finding.value}
            </code>
            {finding.reason && (
              <span className="text-xs text-fg-muted">{finding.reason}</span>
            )}
            {actions &&
              finding.group === "unexpected" &&
              (finding.acknowledged ? (
                <span className="text-xs text-fg-muted">Acknowledged</span>
              ) : (
                <Button
                  size="sm"
                  variant="ghost"
                  className="self-start"
                  aria-label={`Acknowledge ${finding.path}`}
                  disabled={actions.busy}
                  onClick={() => actions.acknowledge([finding.number])}
                >
                  Acknowledge
                </Button>
              ))}
          </li>
        ))}
      </ul>
      {/* Asked for, not scrolled to: a long list would push the rows below
          it out of reach. */}
      {pages.hasNextPage && (
        <Button
          variant="secondary"
          size="sm"
          className="self-start"
          loading={pages.isFetchingNextPage}
          onClick={() => void pages.fetchNextPage()}
        >
          Show more
        </Button>
      )}
    </>
  );
}
