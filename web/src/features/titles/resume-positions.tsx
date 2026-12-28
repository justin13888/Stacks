import { X } from "lucide-react";
import { useListResumePositions } from "@/api/library/library";
import type { ResumePosition, TitleRef } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { formatInstant } from "@/lib/format";
import { numbersLabel, remaining, useClearPosition } from "./resume";

/**
 * Where the caller stopped in the title on a Beam server, whether or not it
 * is in the library. Without a position there is nothing to say, and a
 * failure hides this rather than the page.
 */
export function ResumePositions({ titleRef }: { titleRef: TitleRef }) {
  const positions = useListResumePositions(titleRef, { limit: 200 });
  const items = positions.data?.items ?? [];
  if (items.length === 0) return null;
  return (
    <section aria-labelledby="resume-heading" className="flex flex-col gap-3">
      <h2
        id="resume-heading"
        className="font-display text-lg font-semibold text-fg"
      >
        In progress
      </h2>
      <ul className="flex flex-col gap-2">
        {items.map((position) => (
          <Position key={position.id} titleRef={titleRef} position={position} />
        ))}
      </ul>
    </section>
  );
}

function Position({
  titleRef,
  position,
}: {
  titleRef: TitleRef;
  position: ResumePosition;
}) {
  const clear = useClearPosition(titleRef);
  const label = numbersLabel(position);
  return (
    <li className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-xl border border-line bg-surface px-4 py-2">
      <span className="text-sm text-fg tabular-nums">
        {label && <span className="font-medium">{label} · </span>}
        {remaining(position)}
      </span>
      <span className="text-xs text-fg-muted">
        Stopped {formatInstant(position.changed_at)}
      </span>
      <Button
        size="sm"
        variant="ghost"
        className="ml-auto"
        loading={clear.isPending}
        onClick={() => clear.mutate(position)}
        aria-label={
          label ? `Clear the position of ${label}` : "Clear the position"
        }
      >
        <X aria-hidden className="size-4" />
        Clear
      </Button>
    </li>
  );
}
