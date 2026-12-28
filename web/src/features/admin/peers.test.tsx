// The Admin page's Beam servers tab: whether each one is there, and why not.

import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type { AdminPeer, AdminPeers } from "@/api/schemas";
import {
  json,
  makeSession,
  makeUser,
  mockApi,
  renderApp,
  route,
} from "@/test/utils";

async function openPeers(peers: AdminPeers) {
  mockApi(async (request) => {
    switch (route(request)) {
      case "GET /api/v1/sessions/current":
        return json(makeSession(makeUser({ role: "admin" })));
      case "GET /api/v1/admin/users":
        return json({ items: [], next_cursor: null });
      case "GET /api/v1/admin/peers":
        return json(peers);
    }
    return undefined;
  });
  renderApp("/admin");
  await userEvent.click(
    await screen.findByRole("tab", { name: "Beam servers" }, { timeout: 5000 }),
  );
  return screen.findByRole("tabpanel");
}

function peer(over: Partial<AdminPeer>): AdminPeer {
  return {
    name: "Den",
    address: "https://beam.example.org",
    server_address: "https://beam.example.org",
    fingerprint: "sha256:beef",
    state: "unchecked",
    ...over,
  };
}

describe("Beam servers", () => {
  test("each server says whether it is there, its clock, and its last failure", async () => {
    const panel = await openPeers({
      fingerprint: "sha256:cafe",
      clock_tolerance_seconds: 30,
      beam_servers: [
        peer({
          state: "down",
          server_address: "http://10.0.0.2:8096",
          last_error: "the server could not be reached: connection refused",
          last_failed_at: "2026-10-20T11:30:00Z",
        }),
        peer({
          name: "Attic",
          state: "up",
          last_contact_at: "2026-10-20T12:00:00Z",
          clock_difference_seconds: -45,
        }),
        peer({ name: "Shed", state: "up", clock_difference_seconds: 1 }),
        peer({ name: "Loft", clock_difference_seconds: 0 }),
        peer({ name: "Barn", clock_difference_seconds: 31 }),
        peer({ name: "Mill", clock_difference_seconds: -30 }),
      ],
    });
    const [den, attic, shed, loft, barn, mill] =
      await within(panel).findAllByRole("listitem");
    expect(panel).toHaveTextContent("sha256:cafe");
    expect(den).toHaveTextContent("Den Not reachable");
    expect(den).toHaveTextContent("called at http://10.0.0.2:8096");
    expect(den).toHaveTextContent("Last contactNever");
    expect(den).toHaveTextContent("connection refused");
    expect(den).not.toHaveTextContent("Clock");
    expect(attic).toHaveTextContent("Attic Reachable");
    expect(attic).not.toHaveTextContent("called at");
    expect(attic).not.toHaveTextContent("Never");
    expect(attic).toHaveTextContent(
      "45 seconds behind: more than 30, so it refuses this server's requests",
    );
    expect(shed).toHaveTextContent("1 second ahead");
    expect(shed).not.toHaveTextContent("refuses");
    expect(loft).toHaveTextContent("Loft Not checked yet");
    expect(loft).toHaveTextContent("Same as this server's");
    expect(barn).toHaveTextContent(
      "31 seconds ahead: more than 30, so this server refuses its requests",
    );
    expect(mill).toHaveTextContent("30 seconds behind");
    expect(mill).not.toHaveTextContent("refuses");
  });

  test("a server without a key or peers says what to do", async () => {
    const panel = await openPeers({
      fingerprint: null,
      clock_tolerance_seconds: 30,
      beam_servers: [],
    });
    expect(
      await within(panel).findByText("No Beam server is configured"),
    ).toBeInTheDocument();
    expect(panel).not.toHaveTextContent("fingerprint");
  });
});
