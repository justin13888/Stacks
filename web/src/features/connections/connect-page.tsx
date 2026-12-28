import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { ArrowLeftRight } from "lucide-react";
import { type ReactNode, useState } from "react";
import {
  lookUpPairing,
  useApprovePairing,
} from "@/api/connections/connections";
import type { PairingCode, User } from "@/api/schemas";
import { Logo } from "@/components/layout/logo";
import { Button } from "@/components/ui/button";
import { ErrorState } from "@/components/ui/error-state";
import { Skeleton } from "@/components/ui/skeleton";
import { browserNavigation, isUnauthenticated } from "@/hooks/use-auth";
import { isApiProblem } from "@/lib/api-client";
import { forgetPairing, pendingPairing } from "./pending-pairing";

/** Whether asking again cannot help: only starting over in Beam does. */
function isFinal(error: unknown): boolean {
  return isApiProblem(error) && !error.retryable && error.status < 500;
}

/**
 * Whether the request itself is over, and so not worth keeping. One refused
 * only because the session ended is still good after signing in again.
 */
function isOver(error: unknown): boolean {
  return isFinal(error) && !isUnauthenticated(error);
}

/** `/connect/beam`: approve linking this account to a Beam account. */
export function ConnectPage({ user }: { user: User }) {
  const [pairing] = useState(pendingPairing);
  return (
    <main
      data-testid="connect-page"
      className="flex min-h-dvh items-center justify-center bg-canvas px-4"
    >
      <section className="flex w-full max-w-md flex-col items-center gap-6 rounded-xl border border-line bg-surface p-8 text-center shadow-overlay">
        <Logo />
        {pairing ? (
          <Offer pairing={pairing} user={user} />
        ) : (
          <>
            <Heading title="Nothing to approve">
              To connect a Beam account, start in Beam and choose to connect
              Stacks. A request waits for ten minutes.
            </Heading>
            <Leave />
          </>
        )}
      </section>
    </main>
  );
}

function Heading({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2">
      <h1 className="font-display text-2xl font-bold tracking-tight">
        {title}
      </h1>
      <p className="text-sm text-fg-muted">{children}</p>
    </div>
  );
}

function Leave() {
  return (
    <Link
      to="/settings"
      className="text-sm font-medium text-accent hover:underline"
    >
      Go to settings
    </Link>
  );
}

function Offer({ pairing, user }: { pairing: PairingCode; user: User }) {
  const offer = useQuery({
    queryKey: ["pairing", pairing],
    queryFn: async ({ signal }) => {
      try {
        return await lookUpPairing(pairing, { signal });
      } catch (error) {
        if (isOver(error)) forgetPairing();
        throw error;
      }
    },
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: 0,
  });
  const approve = useApprovePairing({
    mutation: {
      // Shown below; no toast as well.
      meta: { handlesErrors: true },
      onSuccess: ({ continue_url }) => {
        forgetPairing();
        browserNavigation.assign(continue_url);
      },
      onError: (error) => {
        if (isOver(error)) forgetPairing();
      },
    },
  });
  if (offer.isPending)
    return (
      <>
        <p role="status" className="sr-only">
          Asking Beam about this request…
        </p>
        <Skeleton className="h-40 w-full" />
      </>
    );
  if (offer.isError)
    return (
      <>
        <ErrorState
          error={offer.error}
          onRetry={
            isFinal(offer.error) ? undefined : () => void offer.refetch()
          }
          className="py-0"
        />
        <Leave />
      </>
    );
  if (approve.isError && isOver(approve.error))
    return (
      <>
        <ErrorState error={approve.error} className="py-0" />
        <Leave />
      </>
    );
  const { server, beam_account, cancel_url } = offer.data;
  const leaving = approve.isPending || approve.isSuccess;
  return (
    <>
      <Heading title={`Connect to ${server}?`}>
        {server} is a Beam server. Once connected, the two accounts exchange
        what you watch.
      </Heading>
      <dl className="flex w-full flex-wrap items-center justify-center gap-4 rounded-lg bg-surface-sunken p-4">
        <Account at={server} name={beam_account} />
        <ArrowLeftRight aria-hidden className="size-5 text-fg-muted" />
        <Account at="Stacks" name={user.display_name} />
      </dl>
      <p className="text-sm text-fg-muted">
        Only approve this if you just asked for it in Beam and both accounts are
        yours.
      </p>
      {approve.isError && <ErrorState error={approve.error} className="py-0" />}
      <div className="flex flex-wrap justify-center gap-2">
        <Button
          variant="secondary"
          disabled={leaving}
          onClick={() => {
            forgetPairing();
            browserNavigation.assign(cancel_url);
          }}
        >
          Cancel
        </Button>
        <Button
          loading={leaving}
          onClick={() => approve.mutate({ data: pairing })}
        >
          Approve
        </Button>
      </div>
    </>
  );
}

function Account({ at, name }: { at: string; name: string }) {
  return (
    <div className="flex min-w-0 flex-col">
      <dt className="text-xs text-fg-muted">{at}</dt>
      <dd className="break-words font-medium text-fg">{name}</dd>
    </div>
  );
}
