import { useGetPeers } from "@/api/admin/admin";
import type { AdminPeer, PeerState } from "@/api/schemas";
import { EmptyState } from "@/components/ui/empty-state";
import { ErrorState } from "@/components/ui/error-state";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/cn";
import { formatInstant } from "@/lib/format";

const STATE: Record<PeerState, [label: string, tone: string]> = {
  unchecked: ["Not checked yet", "text-fg-muted"],
  up: ["Reachable", "text-success"],
  down: ["Not reachable", "text-danger"],
};

/** This server's link fingerprint, and how each Beam server is doing. */
export function Peers() {
  const peers = useGetPeers();
  if (peers.isPending) return <Skeleton className="h-40" />;
  if (peers.isError)
    return (
      <ErrorState error={peers.error} onRetry={() => void peers.refetch()} />
    );
  const { fingerprint, clock_tolerance_seconds, beam_servers } = peers.data;
  return (
    <div className="flex flex-col gap-4">
      {fingerprint && (
        <dl className="flex flex-col gap-1 text-sm">
          <dt className="text-fg-muted">
            This server's key fingerprint, for the administrator of a Beam
            server
          </dt>
          <dd className="break-all font-mono text-fg">{fingerprint}</dd>
        </dl>
      )}
      {beam_servers.length === 0 ? (
        <EmptyState
          className="py-8"
          title="No Beam server is configured"
          description="Name the Beam servers this server trusts in its configuration to connect them."
        />
      ) : (
        <ul className="flex flex-col divide-y divide-line rounded-xl border border-line bg-surface">
          {beam_servers.map((peer) => (
            <PeerRow
              key={peer.name}
              peer={peer}
              tolerance={clock_tolerance_seconds}
            />
          ))}
        </ul>
      )}
    </div>
  );
}

function PeerRow({ peer, tolerance }: { peer: AdminPeer; tolerance: number }) {
  const [label, tone] = STATE[peer.state];
  const difference = peer.clock_difference_seconds;
  return (
    <li className="flex flex-col gap-2 p-3">
      <span className="font-medium text-fg">
        {peer.name} <span className={cn("text-sm", tone)}>{label}</span>
      </span>
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
        <dt className="text-fg-muted">Address</dt>
        <dd className="break-all">
          {peer.address}
          {peer.server_address !== peer.address &&
            `, called at ${peer.server_address}`}
        </dd>
        <dt className="text-fg-muted">Fingerprint</dt>
        <dd className="break-all font-mono">{peer.fingerprint}</dd>
        <dt className="text-fg-muted">Last contact</dt>
        <dd>
          {peer.last_contact_at ? formatInstant(peer.last_contact_at) : "Never"}
        </dd>
        {difference != null && (
          <>
            <dt className="text-fg-muted">Clock</dt>
            <dd
              className={cn(Math.abs(difference) > tolerance && "text-danger")}
            >
              {clock(difference, tolerance)}
            </dd>
          </>
        )}
        {peer.last_error && (
          <>
            <dt className="text-fg-muted">Last failure</dt>
            <dd className="break-words">
              {peer.last_failed_at && `${formatInstant(peer.last_failed_at)}: `}
              {peer.last_error}
            </dd>
          </>
        )}
      </dl>
    </li>
  );
}

function clock(difference: number, tolerance: number) {
  if (difference === 0) return "Same as this server's";
  const seconds = Math.abs(difference);
  const apart = `${seconds} ${seconds === 1 ? "second" : "seconds"} ${difference > 0 ? "ahead" : "behind"}`;
  if (seconds <= tolerance) return apart;
  // The server that is behind refuses: to it, the other's requests are from
  // the future.
  return difference > 0
    ? `${apart}: more than ${tolerance}, so this server refuses its requests`
    : `${apart}: more than ${tolerance}, so it refuses this server's requests`;
}
