// What the caller can play on the Beam servers they linked. A caller who
// linked none is never asked about.

import { useQuery } from "@tanstack/react-query";
import {
  getListConnectionsQueryKey,
  listConnections,
} from "@/api/connections/connections";
import type { TitleRef } from "@/api/schemas";
import { askForTitle, askWithOthers, quietly } from "./ask";

/** The server keeps its answers for a minute; this only joins what is shown together. */
const STALE_MS = 10_000;

/**
 * The caller's links in use, as one text: empty when there is none. It is part
 * of every key below, so what a link said goes when the link does.
 */
function useLinks(): string {
  const links = useQuery({
    queryKey: [...getListConnectionsQueryKey(), "active"],
    queryFn: ({ signal }) =>
      quietly(
        listConnections({ limit: 200 }, { signal }).then(({ items }) =>
          items
            .filter((link) => link.state === "active")
            .map((link) => link.id)
            .join(" "),
        ),
        "",
      ),
  });
  return links.data ?? "";
}

/** Whether a title can be played on any of the caller's servers. */
export function useIsPlayable(ref: TitleRef): boolean {
  const links = useLinks();
  const found = useQuery({
    queryKey: ["availability", links, "card", ref],
    queryFn: () => askWithOthers(ref),
    enabled: links !== "",
    staleTime: STALE_MS,
  });
  return found.data != null;
}

/**
 * The servers a title can be played on, with its episodes there, and those
 * that did not answer.
 */
export function useAvailability(ref: TitleRef) {
  const links = useLinks();
  const answer = useQuery({
    queryKey: ["availability", links, "title", ref],
    queryFn: () => askForTitle(ref),
    enabled: links !== "",
    staleTime: STALE_MS,
  });
  return {
    servers: answer.data?.titles[0]?.servers ?? [],
    unanswered: answer.data?.unanswered ?? [],
  };
}
