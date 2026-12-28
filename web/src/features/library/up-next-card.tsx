import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Play, X } from "lucide-react";
import { voidPlay } from "@/api/library/library";
import type { UpNextItem } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { reportFailure } from "@/components/ui/error-state";
import { Poster } from "@/components/ui/poster";
import { toast } from "@/components/ui/toast";
import type { EpisodeRef } from "@/features/titles/episodes";
import { displayTitle, usePreferences } from "@/features/titles/preferences";
import {
  numbersLabel,
  remaining,
  useClearPosition,
} from "@/features/titles/resume";
import { formatDay, formatInstant } from "@/lib/format";
import { invalidateTracking, logEpisode } from "./entry";

/** The episode of an item, or `null` when it is a movie. */
function episodeOf({ season, episode }: UpNextItem): EpisodeRef | null {
  return season == null || episode == null ? null : { season, episode };
}

/** Logs the episode, or the movie, an Up Next card offers, with an undo. */
function useLogUpNext() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (item: UpNextItem) =>
      logEpisode(item.title.ref, episodeOf(item)),
    onSuccess: ({ plays }, item) => {
      toast({
        tone: "success",
        title: `Logged ${numbersLabel(item) ?? "the movie"}`,
        description: item.title.title,
        action: {
          label: "Undo",
          onClick: () => {
            void Promise.all(plays.map((play) => voidPlay(play.id)))
              .catch(reportFailure)
              .finally(() => invalidateTracking(queryClient, item.title.ref));
          },
        },
      });
    },
    onError: reportFailure,
    onSettled: (_data, _error, item) =>
      invalidateTracking(queryClient, item.title.ref),
  });
}

/** One title to go on with, and where the caller stopped in it. */
export function UpNextCard({ item }: { item: UpNextItem }) {
  const { title_language } = usePreferences();
  const log = useLogUpNext();
  const name = displayTitle(item.title, title_language);
  const clear = useClearPosition(item.title.ref);
  const label = numbersLabel(item);
  const { position } = item;
  return (
    <article
      aria-label={name}
      className="flex gap-3 rounded-xl border border-line bg-surface p-3 shadow-raised"
    >
      <Link
        to="/titles/$ref"
        params={{ ref: item.title.ref }}
        className="shrink-0 rounded-poster focus-visible:outline-2 focus-visible:outline-ring"
      >
        <Poster
          src={item.title.poster_url}
          title={name}
          size="xs"
          className="w-16"
        />
      </Link>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <Link
          to="/titles/$ref"
          params={{ ref: item.title.ref }}
          className="truncate rounded-sm text-sm font-semibold text-fg hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >
          {name}
        </Link>
        <p className="truncate text-sm text-fg">
          <span className="font-medium tabular-nums">{label ?? "Movie"}</span>
          {item.name && <span className="text-fg-muted"> · {item.name}</span>}
        </p>
        <p className="text-xs text-fg-muted">
          {position
            ? `${remaining(position)} · Stopped ${formatInstant(position.changed_at)}`
            : item.aired
              ? item.last_watched_at
                ? `Last watched ${formatInstant(item.last_watched_at)}`
                : "Ready to watch"
              : item.air_date
                ? `Airs ${formatDay(item.air_date)}`
                : "Air date not announced"}
        </p>
        <div className="mt-auto flex justify-end gap-2">
          {position && (
            <Button
              size="sm"
              variant="ghost"
              loading={clear.isPending}
              onClick={() => clear.mutate(position)}
              aria-label={`Clear the position in ${name}`}
            >
              <X aria-hidden className="size-4" />
              Clear
            </Button>
          )}
          <Button
            size="sm"
            variant={item.aired ? "primary" : "secondary"}
            loading={log.isPending}
            onClick={() => log.mutate(item)}
            aria-label={label ? `Log ${label} of ${name}` : `Log ${name}`}
          >
            <Play aria-hidden className="size-4" />
            Log {label ?? "movie"}
          </Button>
        </div>
      </div>
    </article>
  );
}
