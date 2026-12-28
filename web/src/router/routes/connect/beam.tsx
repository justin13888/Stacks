import { createFileRoute, redirect } from "@tanstack/react-router";
import { ConnectPage } from "@/features/connections/connect-page";
import { keepPairing } from "@/features/connections/pending-pairing";
import { loadSession } from "@/hooks/use-auth";

// Beam sends the browser here with a secret in the fragment, which no server
// sees. It leaves the address before anything else happens, and waits in this
// tab while the user signs in, if they have to.
export const Route = createFileRoute("/connect/beam")({
  beforeLoad: async ({ context, location }) => {
    if (location.hash) {
      keepPairing(location.hash);
      throw redirect({ to: "/connect/beam", replace: true });
    }
    const session = await loadSession(context.queryClient);
    if (!session) throw redirect({ to: "/login", replace: true });
    return { user: session.user };
  },
  component: Connect,
});

function Connect() {
  return <ConnectPage user={Route.useRouteContext().user} />;
}
