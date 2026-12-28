// Where the caller can resume, as linked Beam servers say. Stacks plays
// nothing, so a position can be shown and cleared, never set.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  clearResumePosition,
  getListResumePositionsQueryKey,
  getListUpNextQueryKey,
} from "@/api/library/library";
import type { ResumePosition, TitleRef } from "@/api/schemas";
import { reportFailure } from "@/components/ui/error-state";
import { humanizeMinutes } from "@/lib/format";
import { type EpisodeRef, episodeLabel } from "./episodes";

/** `S2E5`, or `null` for a movie. */
export function numbersLabel({
  season,
  episode,
}: Partial<Record<keyof EpisodeRef, number | null>>): string | null {
  return season == null || episode == null
    ? null
    : episodeLabel({ season, episode });
}

/** `23 min left` or, when the file's length is not known, `10 min in`. */
export function remaining({
  position_ms,
  duration_ms,
}: Pick<ResumePosition, "position_ms" | "duration_ms">): string {
  if (duration_ms == null) {
    return `${humanizeMinutes(Math.floor(position_ms / 60_000))} in`;
  }
  const left = Math.ceil((duration_ms - position_ms) / 60_000);
  return `${humanizeMinutes(Math.max(left, 1))} left`;
}

/** Clears a position of `ref`, here and on the caller's Beam servers. */
export function useClearPosition(ref: TitleRef) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (position: ResumePosition) => clearResumePosition(position.id),
    onError: reportFailure,
    onSettled: () =>
      Promise.all(
        [getListResumePositionsQueryKey(ref), getListUpNextQueryKey()].map(
          (queryKey) => queryClient.invalidateQueries({ queryKey }),
        ),
      ),
  });
}
