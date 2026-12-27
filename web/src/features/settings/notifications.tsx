import { useQueryClient } from "@tanstack/react-query";
import { BellOff } from "lucide-react";
import {
  getGetNotificationSettingsQueryKey,
  useGetNotificationSettings,
  useUpdateNotificationSettings,
} from "@/api/notifications/notifications";
import type {
  NoAddressReason,
  NotificationChannel,
  NotificationChannelKind,
  NotificationEvents,
  NotificationSettings,
} from "@/api/schemas";
import { EmptyState } from "@/components/ui/empty-state";
import { ErrorState, reportFailure } from "@/components/ui/error-state";
import { Skeleton } from "@/components/ui/skeleton";
import { Meta, SettingsSection } from "./section";

const EVENTS: readonly [keyof NotificationEvents, string][] = [
  ["new_episode", "A new episode is out"],
  ["import_completed", "An import is ready"],
];

export const CHANNEL_LABELS: Record<NotificationChannelKind, string> = {
  matrix: "Matrix",
  email: "Email",
};

function whyUnreachable({ channel, no_address }: NotificationChannel): string {
  const reasons: Record<NoAddressReason, string> = {
    missing:
      channel === "matrix"
        ? "Your sign-in provider gave no Matrix ID for you."
        : "Your sign-in provider gave no email address for you.",
    unverified: "Your sign-in provider hasn't verified your email address.",
  };
  return `${reasons[no_address ?? "missing"]} Once it does, sign in again.`;
}

/**
 * Which events reach the user, and where. The administrator sets up the
 * channels and the sign-in provider names the addresses, so the switches are
 * all there is to change here.
 */
export function NotificationsSection() {
  const settings = useGetNotificationSettings();
  return (
    <SettingsSection
      title="Notifications"
      description="What Stacks tells you about. Your addresses come from your sign-in provider."
    >
      {settings.isPending ? (
        <Skeleton className="h-24" />
      ) : settings.isError ? (
        <ErrorState
          error={settings.error}
          onRetry={() => void settings.refetch()}
        />
      ) : settings.data.channels.length === 0 ? (
        <EmptyState
          className="py-6"
          icon={<BellOff aria-hidden className="size-8" />}
          title="Notifications aren't set up"
          description="This server's administrator hasn't configured a way to send them."
        />
      ) : (
        <Configured settings={settings.data} />
      )}
    </SettingsSection>
  );
}

function Configured({ settings }: { settings: NotificationSettings }) {
  const queryClient = useQueryClient();
  const queryKey = getGetNotificationSettingsQueryKey();
  const update = useUpdateNotificationSettings({
    mutation: {
      onSuccess: (saved) => queryClient.setQueryData(queryKey, saved),
      onError: reportFailure,
    },
  });
  return (
    <>
      <ul className="flex flex-col divide-y divide-line rounded-lg border border-line">
        {settings.channels.map((channel) => (
          <li key={channel.channel} className="flex flex-col p-3">
            <span className="font-medium text-fg">
              {CHANNEL_LABELS[channel.channel]}
            </span>
            {channel.address ? (
              <span className="break-all text-sm text-fg-muted">
                {channel.address}
              </span>
            ) : (
              <Meta>{whyUnreachable(channel)}</Meta>
            )}
          </li>
        ))}
      </ul>
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1 text-sm font-medium text-fg">
          Tell me when
        </legend>
        {EVENTS.map(([event, label]) => (
          <label key={event} className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              checked={settings.events[event]}
              disabled={update.isPending}
              onChange={(e) =>
                update.mutate({
                  data: { events: { [event]: e.target.checked } },
                })
              }
              className="size-4 accent-(--color-accent)"
            />
            {label}
          </label>
        ))}
      </fieldset>
    </>
  );
}
