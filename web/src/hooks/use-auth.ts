// The browser session, entirely through the API's httpOnly cookie (ADR-0004).
//
// Nothing here stores a credential: the cookie is set by `createSession`,
// sent by the mutator on every request, and cleared by
// `deleteCurrentSession`. The app only asks the API who it is signed in as.

import {
  type QueryClient,
  type QueryKey,
  queryOptions,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import type { CurrentSession } from "@/api/schemas";
import {
  createOidcAuthorization,
  createSession,
  deleteCurrentSession,
  getCurrentSession,
  getGetCurrentSessionQueryKey,
} from "@/api/sessions/sessions";
import { isApiProblem } from "@/lib/api-client";

/** Whether a failure means "not signed in" rather than "could not tell". */
export function isUnauthenticated(error: unknown): boolean {
  return isApiProblem(error) && error.status === 401;
}

// The generated key is typed for a cached `CurrentSession`, and `queryOptions`
// keeps a type a key already has. As a plain `QueryKey` it takes the type of
// the query below, which also caches `null`.
const sessionKey: QueryKey = getGetCurrentSessionQueryKey();

/**
 * The current session, or `null` when signed out. A 401 is an answer, not an
 * error: it is cached as `null` so the route guard can redirect without
 * retrying. Any other failure (the API is down) stays an error.
 */
export const sessionQueryOptions = queryOptions({
  queryKey: sessionKey,
  queryFn: async ({ signal }): Promise<CurrentSession | null> => {
    try {
      return await getCurrentSession({ signal });
    } catch (error) {
      if (isUnauthenticated(error)) return null;
      throw error;
    }
  },
  staleTime: 5 * 60 * 1000,
  retry: false,
});

/** Resolves the session for a route guard, fetching it at most once. */
export function loadSession(
  queryClient: QueryClient,
): Promise<CurrentSession | null> {
  return queryClient.ensureQueryData(sessionQueryOptions);
}

/** Forgets the session locally after it ended on the server. */
export function markSignedOut(queryClient: QueryClient): void {
  queryClient.setQueryData(sessionQueryOptions.queryKey, null);
}

// The authorization code is single-use, and a callback page can mount twice
// (React StrictMode, a fast re-render). Every mount for the same code shares
// one exchange instead of spending the code twice.
const exchanges = new Map<string, Promise<CurrentSession>>();

/**
 * Trades the identity provider's `code` and `state` for a session cookie.
 * `iss` names the issuer that answered, when the redirect said so.
 */
export function exchangeAuthorizationCode(
  code: string,
  state: string,
  iss?: string,
): Promise<CurrentSession> {
  const existing = exchanges.get(code);
  if (existing) return existing;
  const pending = createSession({ code, state, iss });
  exchanges.set(code, pending);
  return pending;
}

/**
 * Leaves the app for another origin. A separate object so tests can observe
 * the redirect; jsdom's `window.location` cannot be stubbed.
 */
export const browserNavigation = {
  assign(url: string): void {
    window.location.assign(url);
  },
};

/** Sends the browser to the identity provider to sign in. */
export function useSignIn() {
  return useMutation({
    mutationFn: () => createOidcAuthorization(),
    // The sign-in page renders the failure itself; no toast as well.
    meta: { handlesErrors: true },
    onSuccess: ({ authorization_url }) => {
      browserNavigation.assign(authorization_url);
    },
  });
}

/** Ends this browser's session and returns to the sign-in page. */
export function useSignOut() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  return useMutation({
    mutationFn: async () => {
      try {
        await deleteCurrentSession();
      } catch (error) {
        // Already signed out on the server: the local outcome is the same.
        if (!isUnauthenticated(error)) throw error;
      }
    },
    onSuccess: async () => {
      queryClient.clear();
      markSignedOut(queryClient);
      await navigate({ to: "/login" });
    },
  });
}

/** The signed-in user; only call it under the authenticated layout. */
export function useCurrentUser() {
  const { data } = useQuery(sessionQueryOptions);
  return data?.user ?? null;
}
