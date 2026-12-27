import { useGetNotificationDelivery } from "@/api/admin/admin";
import type { ChannelDelivery, ChannelState } from "@/api/schemas";
import { EmptyState } from "@/components/ui/empty-state";
import { ErrorState } from "@/components/ui/error-state";
import { Skeleton } from "@/components/ui/skeleton";
import { CHANNEL_LABELS } from "@/features/settings/notifications";
import { cn } from "@/lib/cn";
import { formatInstant } from "@/lib/format";

const STATE: Record<ChannelState, [label: string, tone: string]> = {
  unchecked: ["Not checked yet", "text-fg-muted"],
  up: ["Working", "text-success"],
  down: ["Not working", "text-danger"],
};

/** Whether notifications are getting out, per configured channel. */
export function NotificationDelivery() {
  const delivery = useGetNotificationDelivery();
  if (delivery.isPending) return <Skeleton className="h-40" />;
  if (delivery.isError)
    return (
      <ErrorState
        error={delivery.error}
        onRetry={() => void delivery.refetch()}
      />
    );
  if (delivery.data.channels.length === 0)
    return (
      <EmptyState
        className="py-8"
        title="No channel is configured"
        description="Set up Matrix or email in the server's configuration to send notifications."
      />
    );
  return (
    <ul className="flex flex-col divide-y divide-line rounded-xl border border-line bg-surface">
      {delivery.data.channels.map((channel) => (
        <ChannelRow key={channel.channel} channel={channel} />
      ))}
    </ul>
  );
}

function ChannelRow({ channel }: { channel: ChannelDelivery }) {
  const [label, tone] = STATE[channel.state];
  return (
    <li className="flex flex-col gap-2 p-3">
      <span className="font-medium text-fg">
        {CHANNEL_LABELS[channel.channel]}{" "}
        <span className={cn("text-sm", tone)}>{label}</span>
      </span>
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
        {channel.checked_at && (
          <>
            <dt className="text-fg-muted">Checked</dt>
            <dd>{formatInstant(channel.checked_at)}</dd>
          </>
        )}
        {channel.error && (
          <>
            <dt className="text-fg-muted">Problem</dt>
            <dd className="break-words">{channel.error}</dd>
          </>
        )}
        <dt className="text-fg-muted">Waiting</dt>
        <dd>
          {channel.waiting}
          {channel.oldest_waiting_at &&
            `, the oldest since ${formatInstant(channel.oldest_waiting_at)}`}
        </dd>
        {channel.last_error && (
          <>
            <dt className="text-fg-muted">Failing messages</dt>
            <dd className="break-words">
              {channel.failing}, last{" "}
              {channel.last_failed_at &&
                `at ${formatInstant(channel.last_failed_at)}`}
              : {channel.last_error}
            </dd>
          </>
        )}
      </dl>
    </li>
  );
}
