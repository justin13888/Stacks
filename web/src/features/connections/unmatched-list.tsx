import {
  infiniteQueryOptions,
  useInfiniteQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { type FormEvent, useId, useState } from "react";
import {
  getListUnmatchedQueryKey,
  listUnmatched,
  useDismissUnmatched,
  useMatchTitle,
} from "@/api/connections/connections";
import type {
  PageUnmatchedTitle,
  TitleSummary,
  UnmatchedReason,
  UnmatchedTitle,
} from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { Dialog, DialogContent } from "@/components/ui/dialog";
import { ErrorState, reportFailure } from "@/components/ui/error-state";
import { Input } from "@/components/ui/input";
import { LoadMore } from "@/components/ui/load-more";
import { toast } from "@/components/ui/toast";
import { TitleSearch } from "@/features/import/title-search";
import { Meta } from "@/features/settings/section";
import { displayTitle, usePreferences } from "@/features/titles/preferences";
import { formatInstant } from "@/lib/format";

const REASON: Record<UnmatchedReason, string> = {
  no_match: "No title fits it.",
  several_matches: "More than one title fits it.",
  numbering: "The title counts its episodes in another way.",
  no_air_date: "The episode has no air date to match it by.",
};

function unmatchedPagesOptions() {
  return infiniteQueryOptions({
    queryKey: [...getListUnmatchedQueryKey(), "pages"] as const,
    queryFn: ({ pageParam, signal }) =>
      listUnmatched({ cursor: pageParam, limit: 50 }, { signal }),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last: PageUnmatchedTitle) =>
      last.next_cursor ?? undefined,
  });
}

/** The title's name, or else the id its Beam server knows it by. */
function nameOf({ name, ids, season }: UnmatchedTitle): string {
  if (name) return name;
  const kind = season == null ? "Movie" : "Show";
  if (ids.tmdb != null) return `${kind} ${ids.tmdb} on TMDB`;
  if (ids.anilist != null) return `${kind} ${ids.anilist} on AniList`;
  if (ids.imdb) return `${kind} ${ids.imdb} on IMDb`;
  if (ids.tvdb != null) return `${kind} ${ids.tvdb} on TheTVDB`;
  return `${kind} without an id`;
}

/** "Season 3, episodes 1–3, 7", or nothing for a movie. */
export function episodesOf({
  season,
  episodes,
}: Pick<UnmatchedTitle, "season" | "episodes">): string {
  if (season == null) return "";
  const runs: [first: number, last: number][] = [];
  for (const number of episodes) {
    const run = runs.at(-1);
    if (run && run[1] + 1 === number) run[1] = number;
    else runs.push([number, number]);
  }
  const listed = runs
    .map(([first, last]) => (first === last ? `${first}` : `${first}–${last}`))
    .join(", ");
  return `Season ${season}, episode${episodes.length > 1 ? "s" : ""} ${listed}`;
}

/** What was watched or started in Beam and matches no title exactly, if anything. */
export function UnmatchedList() {
  const headingId = useId();
  const pages = useInfiniteQuery(unmatchedPagesOptions());
  if (pages.isPending) return null;
  if (pages.isError) {
    return (
      <ErrorState error={pages.error} onRetry={() => void pages.refetch()} />
    );
  }
  const items = pages.data.pages.flatMap((page) => page.items);
  if (items.length === 0) return null;
  return (
    <div className="flex flex-col gap-1 border-t border-line pt-4">
      <h3 id={headingId} className="font-semibold text-fg">
        Unmatched
      </h3>
      <p className="text-sm text-fg-muted">
        You watched or started these in Beam, and Stacks cannot tell exactly
        which title they are.
      </p>
      <ul
        aria-labelledby={headingId}
        className="flex flex-col divide-y divide-line"
      >
        {items.map((item) => (
          <UnmatchedRow key={item.id} item={item} />
        ))}
      </ul>
      <LoadMore
        hasNextPage={pages.hasNextPage}
        isFetchingNextPage={pages.isFetchingNextPage}
        fetchNextPage={() => pages.fetchNextPage()}
      />
    </div>
  );
}

function UnmatchedRow({ item }: { item: UnmatchedTitle }) {
  const queryClient = useQueryClient();
  const [open, setOpen] = useState<"choose" | "dismiss" | null>(null);
  const name = nameOf(item);
  const episodes = episodesOf(item);
  const close = (isOpen: boolean) => {
    if (!isOpen) setOpen(null);
  };
  const dismiss = useDismissUnmatched({
    mutation: {
      onSuccess: () => toast({ tone: "success", title: "Dismissed" }),
      onError: reportFailure,
      onSettled: () => {
        setOpen(null);
        return queryClient.invalidateQueries({
          queryKey: getListUnmatchedQueryKey(),
        });
      },
    },
  });
  return (
    <li className="flex flex-wrap items-center gap-3 py-3">
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="break-words font-medium text-fg">{name}</span>
        {episodes && <span className="text-sm text-fg">{episodes}</span>}
        <span className="text-sm text-fg-muted">{REASON[item.reason]}</span>
        <Meta>
          From {item.servers.join(", ")} · since {formatInstant(item.since)}
        </Meta>
      </div>
      <Button
        size="sm"
        aria-label={`Choose the title for ${name}`}
        onClick={() => setOpen("choose")}
      >
        Choose title
      </Button>
      <Button
        variant="secondary"
        size="sm"
        aria-label={`Dismiss ${name}`}
        onClick={() => setOpen("dismiss")}
      >
        Dismiss
      </Button>
      <Dialog open={open === "choose"} onOpenChange={close}>
        <DialogContent
          title={`What is ${name}?`}
          description={
            episodes
              ? "The later episodes of this season follow the one you choose, those still to come too."
              : undefined
          }
        >
          <ChoiceForm item={item} onDone={() => setOpen(null)} />
        </DialogContent>
      </Dialog>
      <ConfirmDialog
        open={open === "dismiss"}
        onOpenChange={close}
        title={`Dismiss ${name}?`}
        description={
          episodes
            ? "These episodes and the later ones of the season are left out of your history. You cannot take this back."
            : "It is left out of your history. You cannot take this back."
        }
        confirmLabel="Dismiss"
        pending={dismiss.isPending}
        onConfirm={() => dismiss.mutate({ id: item.id })}
      />
    </li>
  );
}

/** Picks a title and, for a show, the episode there that the first one is. */
function ChoiceForm({
  item,
  onDone,
}: {
  item: UnmatchedTitle;
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const { title_language } = usePreferences();
  const [title, setTitle] = useState<TitleSummary | null>(null);
  const [season, setSeason] = useState("");
  const [episode, setEpisode] = useState(String(item.episodes[0] ?? 1));
  const match = useMatchTitle({
    mutation: {
      onSuccess: () => {
        toast({ tone: "success", title: "Matched" });
        onDone();
        // The plays that waited are in the library and the history now.
        void queryClient.invalidateQueries();
      },
      onError: reportFailure,
    },
  });
  const isShow = item.season != null;
  // AniList has an entry for each season.
  const oneSeason = title?.ref.startsWith("anilist:") ?? false;

  function pick(picked: TitleSummary) {
    setTitle(picked);
    setSeason(
      picked.ref.startsWith("anilist:") ? "1" : String(item.season ?? 1),
    );
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!title) return;
    match.mutate({
      id: item.id,
      data: {
        ref: title.ref,
        ...(isShow && { season: Number(season), episode: Number(episode) }),
      },
    });
  }

  if (!title) {
    return (
      <TitleSearch
        label="Search for the title"
        initial={item.name ?? ""}
        onSelect={pick}
      />
    );
  }
  return (
    <form onSubmit={submit} className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-3">
        <span className="min-w-0 break-words font-medium text-fg">
          {displayTitle(title, title_language)}
        </span>
        <Button variant="ghost" size="sm" onClick={() => setTitle(null)}>
          Change
        </Button>
      </div>
      {isShow && (
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-2 text-sm text-fg-muted">
            Season {item.season}, episode {item.episodes[0]} in Beam is
          </legend>
          <div className="grid grid-cols-2 gap-3">
            <Input
              label="Season"
              type="number"
              min={0}
              required
              disabled={oneSeason}
              value={season}
              onChange={(e) => setSeason(e.target.value)}
            />
            <Input
              label="Episode"
              type="number"
              min={0}
              required
              value={episode}
              onChange={(e) => setEpisode(e.target.value)}
            />
          </div>
        </fieldset>
      )}
      <Button type="submit" className="self-end" loading={match.isPending}>
        Match
      </Button>
    </form>
  );
}
