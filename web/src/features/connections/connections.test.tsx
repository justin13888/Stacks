// Connecting a Beam account in the real app, from the address Beam sends the
// browser to, and the connections in Settings.

import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { Connection } from "@/api/schemas";
import { browserNavigation } from "@/hooks/use-auth";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import {
  json,
  makeSession,
  mockApi,
  problem,
  renderApp,
  requestsOf,
  route,
} from "@/test/utils";
import { keepPairing, pendingPairing } from "./pending-pairing";

const FRAGMENT = "peer=sha256:beef&code=c0de";
const ADDRESS = `/connect/beam#${FRAGMENT}`;
const LOOKUP = "POST /api/v1/connections/pairings/lookup";
const APPROVE = "POST /api/v1/connections/pairings/approve";
const CANCEL_URL = "https://den.example/connect/stacks#cancelled";
const CONTINUE_URL = "https://den.example/connect/stacks#confirmation=f00";

let assign: ReturnType<typeof vi.spyOn>;
beforeEach(() => {
  assign = vi.spyOn(browserNavigation, "assign").mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  window.sessionStorage.clear();
});

type Answer = () => Response;
const offered: Answer = () =>
  json({ server: "Den", beam_account: "ada@beam", cancel_url: CANCEL_URL });

function pairingApi({
  signedIn = () => true,
  lookup = offered,
  approve = () => json({ continue_url: CONTINUE_URL }),
}: {
  signedIn?: () => boolean;
  lookup?: Answer;
  approve?: Answer;
} = {}) {
  const bodies: unknown[] = [];
  const api = mockApi(async (request) => {
    switch (route(request)) {
      case "GET /api/v1/sessions/current":
        return signedIn() ? json(makeSession()) : problem(401);
      case LOOKUP:
        bodies.push(await request.json());
        return lookup();
      case APPROVE:
        bodies.push(await request.json());
        return approve();
    }
    return undefined;
  });
  return { api, bodies };
}

describe("approving a connection", () => {
  test("shows both accounts, and goes back to Beam once approved", async () => {
    const { bodies } = pairingApi();
    const { router, container } = renderApp(ADDRESS);
    await screen.findByRole("heading", { name: "Connect to Den?" });
    // The secret is gone from the address and from the history.
    expect(router.state.location.href).toBe("/connect/beam");
    expect(router.history.length).toBe(1);
    expect(screen.getByText("ada@beam")).toBeInTheDocument();
    expect(screen.getByText("Ada Lovelace")).toBeInTheDocument();
    await expectNoSeriousA11yViolations(container);
    expect(assign).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(assign).toHaveBeenCalledWith(CONTINUE_URL));
    const pairing = { server: "sha256:beef", code: "c0de" };
    expect(bodies).toEqual([pairing, pairing]);
    expect(pendingPairing()).toBeNull();
  });

  test("cancelling tells Beam and approves nothing", async () => {
    const { api } = pairingApi();
    renderApp(ADDRESS);
    await userEvent.click(
      await screen.findByRole("button", { name: "Cancel" }),
    );
    expect(assign).toHaveBeenCalledWith(CANCEL_URL);
    expect(requestsOf(api)).not.toContain(APPROVE);
    expect(pendingPairing()).toBeNull();
  });

  test("the request waits while the user signs in", async () => {
    let signedIn = false;
    const { api } = pairingApi({ signedIn: () => signedIn });
    const first = renderApp(ADDRESS);
    await screen.findByTestId("login-page");
    expect(first.router.state.location.href).toBe("/login");
    expect(requestsOf(api)).not.toContain(LOOKUP);
    first.unmount();

    mockApi((request) => {
      switch (route(request)) {
        case "POST /api/v1/sessions":
          signedIn = true;
          return json(makeSession(), 201);
        case "GET /api/v1/sessions/current":
          return signedIn ? json(makeSession()) : problem(401);
        case LOOKUP:
          return offered();
      }
      return undefined;
    });
    renderApp("/auth/callback?code=pairing-sign-in&state=s");
    await screen.findByRole("heading", { name: "Connect to Den?" });
  });

  test("a signed-in visitor of the sign-in page is led to the request", async () => {
    pairingApi();
    keepPairing(FRAGMENT);
    renderApp("/login");
    await screen.findByRole("heading", { name: "Connect to Den?" });
  });

  test("a refused code says so, and is not kept", async () => {
    pairingApi({ lookup: () => problem(404, "pairing-refused") });
    renderApp(ADDRESS);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "pairing-refused",
    );
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(
      screen.getByRole("link", { name: "Go to settings" }),
    ).toHaveAttribute("href", "/settings");
    expect(pendingPairing()).toBeNull();
  });

  test.each([
    [404, "pairing-refused"],
    [409, "already-connected"],
  ])(
    "an approval refused with %i %s ends the request",
    async (status, type) => {
      pairingApi({ approve: () => problem(status, type) });
      renderApp(ADDRESS);
      await userEvent.click(
        await screen.findByRole("button", { name: "Approve" }),
      );
      expect(await screen.findByRole("alert")).toHaveTextContent(type);
      expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
      expect(
        screen.getByRole("link", { name: "Go to settings" }),
      ).toBeInTheDocument();
      expect(assign).not.toHaveBeenCalled();
      expect(pendingPairing()).toBeNull();
    },
  );

  test("a session that ends before approving keeps the request", async () => {
    let signedIn = true;
    pairingApi({
      signedIn: () => signedIn,
      approve: () => {
        signedIn = false;
        return problem(401);
      },
    });
    renderApp(ADDRESS);
    await userEvent.click(
      await screen.findByRole("button", { name: "Approve" }),
    );
    await screen.findByTestId("login-page");
    expect(pendingPairing()).not.toBeNull();
  });

  test("an outage can be tried again, before and after approving", async () => {
    let up = false;
    const unless = (answer: Answer) => () =>
      up ? answer() : problem(502, "beam-server-unavailable");
    pairingApi({
      lookup: unless(offered),
      approve: unless(() => json({ continue_url: CONTINUE_URL })),
    });
    renderApp(ADDRESS);
    const again = await screen.findByRole(
      "button",
      { name: "Try again" },
      { timeout: 5000 },
    );
    up = true;
    await userEvent.click(again);
    const approve = await screen.findByRole("button", { name: "Approve" });
    up = false;
    await userEvent.click(approve);
    await screen.findByRole("alert");
    expect(assign).not.toHaveBeenCalled();
    expect(pendingPairing()).not.toBeNull();
    up = true;
    await userEvent.click(approve);
    await waitFor(() => expect(assign).toHaveBeenCalledWith(CONTINUE_URL));
  });

  test("an address without a request has nothing to approve", async () => {
    const { api } = pairingApi();
    keepPairing(FRAGMENT);
    renderApp("/connect/beam#code=only");
    await screen.findByRole("heading", { name: "Nothing to approve" });
    expect(requestsOf(api)).not.toContain(LOOKUP);
  });

  test("a request is dropped after ten minutes", () => {
    vi.useFakeTimers();
    keepPairing(FRAGMENT);
    vi.advanceTimersByTime(10 * 60 * 1000);
    expect(pendingPairing()).not.toBeNull();
    vi.advanceTimersByTime(1);
    expect(pendingPairing()).toBeNull();
    window.sessionStorage.setItem("stacks.pairing", "{");
    expect(pendingPairing()).toBeNull();
  });
});

function connection(over: Partial<Connection>): Connection {
  return {
    id: "0190a8e0-0000-7000-8000-0000000000c1",
    server: "Den",
    beam_account: "ada",
    state: "active",
    connected_at: "2026-12-01T00:00:00Z",
    ended_at: null,
    ...over,
  };
}

async function openSettings(items: Connection[], refuse = false) {
  const api = mockApi((request) => {
    switch (route(request)) {
      case "GET /api/v1/sessions/current":
        return json(makeSession());
      case "GET /api/v1/connections":
        return json({ items, next_cursor: null });
      case "GET /api/v1/connections/unmatched":
        return json({ items: [], next_cursor: null });
      case `DELETE /api/v1/connections/${items[0]?.id}`:
        if (refuse) return problem(500, "internal");
        items[0] = connection({
          state: "ended",
          ended_at: "2026-12-02T00:00:00Z",
        });
        return new Response(null, { status: 204 });
    }
    return undefined;
  });
  renderApp("/settings");
  const section = await screen.findByRole("region", { name: "Connections" });
  return { api, section };
}

describe("connections in settings", () => {
  test("lists each with its state, and disconnects one", async () => {
    const { section } = await openSettings([
      connection({}),
      connection({ id: "c2", server: "Attic", state: "server_removed" }),
    ]);
    const [den, attic] = await within(section).findAllByRole("listitem");
    expect(den).toHaveTextContent("ada on Den Connected");
    expect(attic).toHaveTextContent("Removed by the administrator");

    await userEvent.click(
      within(section).getByRole("button", { name: "Disconnect Den" }),
    );
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Disconnect" }),
    );
    await waitFor(() =>
      expect(within(section).getAllByRole("listitem")[0]).toHaveTextContent(
        "ada on Den Disconnected",
      ),
    );
    expect(
      within(section).queryByRole("button", { name: "Disconnect Den" }),
    ).toBeNull();
  });

  test("a disconnect that fails is reported", async () => {
    const { section } = await openSettings([connection({})], true);
    await userEvent.click(
      await within(section).findByRole("button", { name: "Disconnect Den" }),
    );
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Disconnect" }),
    );
    await screen.findByText("internal");
    expect(section).toHaveTextContent("ada on Den Connected");
  });

  test("says how to connect the first one", async () => {
    const { section } = await openSettings([]);
    await within(section).findByText("No Beam account is connected");
    expect(section).toHaveTextContent("start in Beam");
  });

  test("says what a connected server can see", async () => {
    const { section } = await openSettings([connection({})]);
    expect(section).toHaveTextContent(
      "A connected server can see your account name, what you have watched and where you stopped, the titles you plan to watch and your favourites, but not your scores, notes, tags or other lists. To show what you can play, Stacks also asks it about titles you view, including those in your lists.",
    );
  });
});
