// Asking which titles can be played, many cards at a time: every card asks for
// its own title, and those that ask together share a request.

import { findAvailability } from "@/api/availability/availability";
import type {
  AvailabilityAnswer,
  AvailableTitle,
  TitleRef,
} from "@/api/schemas";
import { isUnauthenticated } from "@/hooks/use-auth";

/** The most titles the server takes in one request. */
const MAX_TITLES = 100;

const NOTHING: AvailabilityAnswer = { titles: [], unanswered: [] };

/**
 * `failed` in place of an error: what cannot be asked is not shown, and never
 * disturbs the page. Only the end of the session is passed on.
 */
export function quietly<T>(asked: Promise<T>, failed: T): Promise<T> {
  return asked.catch((error: unknown) => {
    if (isUnauthenticated(error)) throw error;
    return failed;
  });
}

/** Where one title, and each of its episodes, can be played. */
export function askForTitle(ref: TitleRef): Promise<AvailabilityAnswer> {
  return quietly(findAvailability({ titles: [ref], episodes: true }), NOTHING);
}

interface Waiting {
  ref: TitleRef;
  answer: (found: AvailableTitle | null | Promise<never>) => void;
}

let waiting: Waiting[] = [];

async function send(asked: readonly Waiting[]) {
  const titles = [...new Set(asked.map(({ ref }) => ref))];
  try {
    const found = await quietly(findAvailability({ titles }), NOTHING);
    const byRef = new Map(found.titles.map((title) => [title.ref, title]));
    for (const { ref, answer } of asked) answer(byRef.get(ref) ?? null);
  } catch (error) {
    for (const { answer } of asked) answer(Promise.reject(error));
  }
}

function flush() {
  const asked = waiting;
  waiting = [];
  for (let at = 0; at < asked.length; at += MAX_TITLES) {
    void send(asked.slice(at, at + MAX_TITLES));
  }
}

/** Where a title can be played, or `null`: asked with the other cards'. */
export function askWithOthers(ref: TitleRef): Promise<AvailableTitle | null> {
  return new Promise((answer) => {
    if (waiting.length === 0) setTimeout(flush);
    waiting.push({ ref, answer });
  });
}
