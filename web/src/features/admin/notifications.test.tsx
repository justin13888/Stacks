// The Admin page's notifications tab: whether each channel is getting
// notifications out.

import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type { ChannelDelivery } from "@/api/schemas";
import {
  json,
  makeSession,
  makeUser,
  mockApi,
  renderApp,
  route,
} from "@/test/utils";

function deliveryServer(channels: ChannelDelivery[]) {
  mockApi(async (request) => {
    switch (route(request)) {
      case "GET /api/v1/sessions/current":
        return json(makeSession(makeUser({ role: "admin" })));
      case "GET /api/v1/admin/users":
        return json({ items: [], next_cursor: null });
      case "GET /api/v1/admin/notification-delivery":
        return json({ channels });
    }
    return undefined;
  });
}

describe("notification delivery", () => {
  test("the notifications tab says which channel is down, why, and what waits", async () => {
    deliveryServer([
      {
        channel: "matrix",
        state: "down",
        checked_at: "2026-10-20T12:00:00Z",
        error: "the homeserver answered 401 M_UNKNOWN_TOKEN",
        waiting: 3,
        oldest_waiting_at: "2026-10-20T08:00:00Z",
        failing: 0,
      },
      {
        channel: "email",
        state: "up",
        checked_at: "2026-10-20T12:00:00Z",
        waiting: 1,
        oldest_waiting_at: "2026-10-20T11:00:00Z",
        failing: 1,
        last_error: "the mail server answered 550",
        last_failed_at: "2026-10-20T11:30:00Z",
      },
    ]);
    renderApp("/admin");
    await userEvent.click(
      await screen.findByRole(
        "tab",
        { name: "Notifications" },
        { timeout: 5000 },
      ),
    );
    const [matrix, email] = await within(
      await screen.findByRole("tabpanel"),
    ).findAllByRole("listitem");
    expect(matrix).toHaveTextContent("Matrix Not working");
    expect(matrix).toHaveTextContent("401 M_UNKNOWN_TOKEN");
    expect(matrix).toHaveTextContent("3, the oldest since");
    expect(matrix).not.toHaveTextContent("Failing messages");
    expect(email).toHaveTextContent("Email Working");
    expect(email).toHaveTextContent("the mail server answered 550");
  });

  test("the notifications tab says when no channel is configured", async () => {
    deliveryServer([]);
    renderApp("/admin");
    await userEvent.click(
      await screen.findByRole(
        "tab",
        { name: "Notifications" },
        { timeout: 5000 },
      ),
    );
    expect(
      await screen.findByText("No channel is configured"),
    ).toBeInTheDocument();
  });
});
