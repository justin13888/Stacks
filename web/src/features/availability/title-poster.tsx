import { MonitorPlay } from "lucide-react";
import type { TitleSummary } from "@/api/schemas";
import { Poster, type PosterProps } from "@/components/ui/poster";
import { cn } from "@/lib/cn";
import { useIsPlayable } from "./use-availability";

/** A title's poster, with a badge once it is known to be playable on Beam. */
export function TitlePoster({
  of,
  name,
  ...poster
}: {
  of: Pick<TitleSummary, "ref" | "poster_url">;
  /** The title as the caller reads it. */
  name: string;
} & Pick<PosterProps, "size" | "className">) {
  const playable = useIsPlayable(of.ref);
  return (
    <Poster
      src={of.poster_url}
      title={name}
      badge={playable && <BeamBadge small={poster.size === "xs"} />}
      {...poster}
    />
  );
}

function BeamBadge({ small }: { small: boolean }) {
  return (
    <span
      title="On Beam"
      className={cn(
        "absolute flex items-center justify-center rounded-full bg-accent text-fg-on-accent shadow-raised",
        small ? "right-0.5 bottom-0.5 size-4" : "right-1.5 bottom-1.5 size-6",
      )}
    >
      <MonitorPlay aria-hidden className={small ? "size-2.5" : "size-3.5"} />
      <span className="sr-only">On Beam</span>
    </span>
  );
}
