import { CloudOff, Play } from "lucide-react";
import { useListResumePositions } from "@/api/library/library";
import type { LibraryEntryDetail, TitleRef } from "@/api/schemas";
import { useAvailability } from "./use-availability";

/** The positions the title page lists, from the same query. */
function usePositions(titleRef: TitleRef) {
  return useListResumePositions(titleRef, { limit: 200 }).data?.items ?? [];
}

/**
 * A link to the title on each Beam server that has it for the caller. It says
 * "Resume" for a title in progress: one with somewhere to resume, or one the
 * caller is watching. A server that did not answer is mentioned, no more.
 */
export function PlayOnBeam({
  titleRef,
  entry,
}: {
  titleRef: TitleRef;
  entry: LibraryEntryDetail | null;
}) {
  const { servers, unanswered } = useAvailability(titleRef);
  const positions = usePositions(titleRef);
  if (servers.length === 0 && unanswered.length === 0) return null;
  const verb =
    positions.length > 0 || entry?.status === "watching" ? "Resume" : "Play";
  return (
    <section aria-label="Beam" className="flex flex-wrap items-center gap-3">
      {servers.map(({ server, url }) => (
        <a
          key={server}
          href={url}
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex h-10 items-center gap-2 rounded-md bg-accent px-4 text-sm font-medium text-fg-on-accent shadow-raised hover:bg-accent-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
        >
          <Play aria-hidden className="size-4" />
          {verb} on Beam
          {servers.length > 1 && ` (${server})`}
        </a>
      ))}
      {unanswered.length > 0 && (
        <p className="flex items-center gap-1.5 text-xs text-fg-muted">
          <CloudOff aria-hidden className="size-3.5 text-warning" />
          {unanswered.join(" and ")} didn't answer, so what you can play there
          isn't shown.
        </p>
      )}
    </section>
  );
}

export interface EpisodeLink {
  server: string;
  url: string;
  /** Says which server, when the title is on several. */
  label: string;
}

/** The links to each playable episode of a season, by its number. */
export function useEpisodeLinks(
  titleRef: TitleRef,
  season: number,
): ReadonlyMap<number, EpisodeLink[]> {
  const { servers } = useAvailability(titleRef);
  const started = new Set(
    usePositions(titleRef)
      .filter((position) => position.season === season)
      .map((position) => position.episode),
  );
  const links = new Map<number, EpisodeLink[]>();
  for (const { server, episodes } of servers) {
    const where = servers.length > 1 ? `Beam (${server})` : "Beam";
    for (const { episode, url } of episodes.filter(
      (e) => e.season === season,
    )) {
      const verb = started.has(episode) ? "Resume" : "Play";
      const label = `${verb} S${season}E${episode} on ${where}`;
      const others = links.get(episode) ?? [];
      links.set(episode, [...others, { server, url, label }]);
    }
  }
  return links;
}

export function EpisodeLinks({ links = [] }: { links?: EpisodeLink[] }) {
  return links.map(({ server, url, label }) => (
    <a
      key={server}
      href={url}
      target="_blank"
      rel="noopener noreferrer"
      aria-label={label}
      title={label}
      className="inline-flex size-8 shrink-0 items-center justify-center rounded-sm text-accent hover:bg-surface-raised focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
    >
      <Play aria-hidden className="size-4" />
    </a>
  ));
}
