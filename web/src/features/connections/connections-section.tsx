import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import {
  getListConnectionsQueryKey,
  useDeleteConnection,
  useListConnections,
} from "@/api/connections/connections";
import type { Connection, ConnectionState } from "@/api/schemas";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { EmptyState } from "@/components/ui/empty-state";
import { ErrorState, reportFailure } from "@/components/ui/error-state";
import { Skeleton } from "@/components/ui/skeleton";
import { toast } from "@/components/ui/toast";
import { Meta, SettingsSection } from "@/features/settings/section";
import { cn } from "@/lib/cn";
import { formatInstant } from "@/lib/format";
import { UnmatchedList } from "./unmatched-list";

const STATE: Record<ConnectionState, [label: string, tone: string]> = {
  active: ["Connected", "text-success"],
  server_removed: ["Removed by the administrator", "text-danger"],
  ended: ["Disconnected", "text-fg-muted"],
};

/** One connection per Beam server; there are only a few servers. */
const PAGE = 200;

/** The Beam accounts this one is linked to, each of which can be let go. */
export function ConnectionsSection() {
  const connections = useListConnections({ limit: PAGE });
  return (
    <SettingsSection
      title="Connections"
      description="Your accounts on Beam servers. To connect one, start in Beam and choose to connect Stacks. A connected server can see your account name, what you have watched and where you stopped, the titles you plan to watch and your favourites, but not your scores, notes, tags or other lists. To show what you can play, Stacks also asks it about titles you view, including those in your lists."
    >
      {connections.isPending ? (
        <Skeleton className="h-20" />
      ) : connections.isError ? (
        <ErrorState
          error={connections.error}
          onRetry={() => void connections.refetch()}
        />
      ) : connections.data.items.length === 0 ? (
        <EmptyState className="py-8" title="No Beam account is connected" />
      ) : (
        <ul className="flex flex-col divide-y divide-line">
          {connections.data.items.map((connection) => (
            <ConnectionRow key={connection.id} connection={connection} />
          ))}
        </ul>
      )}
      <UnmatchedList />
    </SettingsSection>
  );
}

function ConnectionRow({ connection }: { connection: Connection }) {
  const queryClient = useQueryClient();
  const [confirming, setConfirming] = useState(false);
  const { id, server, beam_account, state, connected_at, ended_at } =
    connection;
  const [label, tone] = STATE[state];
  const disconnect = useDeleteConnection({
    mutation: {
      onSuccess: () => toast({ tone: "success", title: "Disconnected" }),
      onError: reportFailure,
      onSettled: () => {
        setConfirming(false);
        return queryClient.invalidateQueries({
          queryKey: getListConnectionsQueryKey(),
        });
      },
    },
  });
  return (
    <li className="flex flex-wrap items-center gap-3 py-3">
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="break-words font-medium text-fg">
          {beam_account} on {server}{" "}
          <span className={cn("text-sm", tone)}>{label}</span>
        </span>
        <Meta>
          Connected {formatInstant(connected_at)}
          {ended_at ? ` · disconnected ${formatInstant(ended_at)}` : ""}
        </Meta>
      </div>
      {state !== "ended" && (
        <Button
          variant="secondary"
          size="sm"
          aria-label={`Disconnect ${server}`}
          onClick={() => setConfirming(true)}
        >
          Disconnect
        </Button>
      )}
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title={`Disconnect ${server}?`}
        description="Nothing more is exchanged with it, in either direction. What it already added to your history stays. You can connect again from Beam."
        confirmLabel="Disconnect"
        pending={disconnect.isPending}
        onConfirm={() => disconnect.mutate({ id })}
      />
    </li>
  );
}
