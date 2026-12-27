// Settings in the real app: preferences that change rendering everywhere,
// sessions, API tokens shown once, and notifications.

import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, test } from "vitest";
import type {
  ApiToken,
  LibraryEntry,
  NotificationSettings,
  Session,
  User,
} from "@/api/schemas";
import { expectNoSeriousA11yViolations } from "@/test/axe";
import { fakeApi, makeTitle } from "@/test/fake-api";
import { json, makeUser, renderApp } from "@/test/utils";
import { describeDevice } from "./sessions";

const FRIEREN = makeTitle({
  ref: "anilist:show:154587",
  title: "Frieren: Beyond Journey's End",
  original_title: "葬送のフリーレン",
  category: "anime",
});

const ENTRY: LibraryEntry = {
  title: { ...FRIEREN, library: null },
  status: "watching",
  score: 80,
  favourite: false,
  notes: null,
  tags: [],
  progress: {
    runs: 1,
    rewatches: 0,
    plays: 0,
    current_run_plays: 0,
    current_run_episodes: 0,
  },
  added_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-10-01T00:00:00Z",
};

const THIS_BROWSER: Session = {
  id: "0190a8e0-0000-7000-8000-0000000000aa",
  current: true,
  user_agent:
    "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
  created_at: "2026-10-01T00:00:00Z",
  last_seen_at: "2026-10-20T00:00:00Z",
  expires_at: "2026-11-01T00:00:00Z",
};

const PHONE: Session = {
  id: "0190a8e0-0000-7000-8000-0000000000ab",
  current: false,
  user_agent:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1",
  ip: "203.0.113.7",
  created_at: "2026-09-01T00:00:00Z",
  last_seen_at: "2026-10-19T00:00:00Z",
  expires_at: "2026-11-01T00:00:00Z",
};

const OLD_TOKEN: ApiToken = {
  id: "0190a8e0-0000-7000-8000-0000000000d1",
  name: "Old script",
  prefix: "stk_ab12",
  scopes: ["read"],
  created_at: "2026-01-01T00:00:00Z",
  last_used_at: null,
  expires_at: null,
};

const NOW = "2026-10-20T12:00:00Z";

interface Server {
  sessions?: Session[];
  tokens?: ApiToken[];
  notifications?: NotificationSettings;
}

/** A settings API: a stateful store of sessions, tokens and switches. */
function settingsServer(seed: Server = {}) {
  const sessions = [...(seed.sessions ?? [THIS_BROWSER])];
  let tokens = [...(seed.tokens ?? [])];
  let notifications = seed.notifications ?? {
    channels: [],
    events: { new_episode: false, import_completed: false },
  };
  let user: User = makeUser();
  const fake = fakeApi({
    titles: [FRIEREN],
    extra: (request, path) => {
      const method = request.method;
      // The fake has read the body already, and recorded it as a write.
      // biome-ignore lint/suspicious/noExplicitAny: a test double's request body
      const body: any = method === "GET" ? undefined : fake.writes.at(-1)?.body;
      if (method === "PATCH" && path === "/me") {
        user = {
          ...user,
          ...(body.display_name ? { display_name: body.display_name } : {}),
          preferences: { ...user.preferences, ...body.preferences },
        };
        return json(user);
      }
      if (method === "GET" && path === "/library") {
        return json({ items: [ENTRY], next_cursor: null });
      }
      if (method === "GET" && path === "/sessions") {
        return json({ items: sessions, next_cursor: null });
      }
      const sessionMatch = path.match(/^\/sessions\/([^/]+)$/);
      if (method === "DELETE" && sessionMatch) {
        const at = sessions.findIndex((s) => s.id === sessionMatch[1]);
        sessions.splice(at, 1);
        return new Response(null, { status: 204 });
      }
      if (method === "GET" && path === "/me/api-tokens") {
        return json({ items: tokens, next_cursor: null });
      }
      if (method === "POST" && path === "/me/api-tokens") {
        const token: ApiToken = {
          id: "0190a8e0-0000-7000-8000-0000000000d2",
          name: body.name,
          prefix: "stk_9f8e",
          scopes: body.scopes,
          created_at: NOW,
          expires_at: body.expires_at ?? null,
          last_used_at: null,
        };
        tokens = [token, ...tokens];
        return json({ token, secret: "stk_9f8e_secret-value-shown-once" }, 201);
      }
      const tokenMatch = path.match(/^\/me\/api-tokens\/([^/]+)$/);
      if (method === "DELETE" && tokenMatch) {
        tokens = tokens.filter((t) => t.id !== tokenMatch[1]);
        return new Response(null, { status: 204 });
      }
      if (path === "/notification-settings") {
        if (method === "PATCH") {
          const events = { ...notifications.events, ...body.events };
          notifications = { ...notifications, events };
        }
        return json(notifications);
      }
      return undefined;
    },
  });
  return fake;
}

async function chooseOption(name: string, option: string | RegExp) {
  await userEvent.click(screen.getByRole("combobox", { name }));
  await userEvent.click(await screen.findByRole("option", { name: option }));
}

describe("settings", () => {
  test("saved preferences change how every page renders scores and titles", async () => {
    const fake = settingsServer();
    const { router } = renderApp("/settings");
    await screen.findByRole(
      "heading",
      { name: "Profile and preferences" },
      {
        timeout: 5000,
      },
    );

    await chooseOption("Score format", /5 stars/);
    await chooseOption("Title language", "Native");
    await userEvent.click(screen.getByRole("button", { name: "Save changes" }));

    await screen.findByText("Settings saved");
    expect(fake.writesTo("/me")).toEqual([
      {
        method: "PATCH",
        path: "/me",
        body: {
          preferences: { score_format: "point_5", title_language: "native" },
        },
      },
    ]);
    // Nothing left to save once it is saved.
    expect(screen.getByRole("button", { name: "Save changes" })).toBeDisabled();

    await router.navigate({ to: "/library" });
    const card = await screen.findByRole(
      "article",
      { name: "葬送のフリーレン" },
      { timeout: 5000 },
    );
    expect(
      within(card).getByRole("img", { name: "Score: 4 / 5" }),
    ).toBeInTheDocument();
  });

  test("a theme chosen in the account menu shows here and isn't sent back", async () => {
    const fake = settingsServer();
    renderApp("/settings");
    await screen.findByRole(
      "heading",
      { name: "Profile and preferences" },
      { timeout: 5000 },
    );

    const [menu] = await screen.findAllByRole("button", {
      name: /Account menu/,
    });
    await userEvent.click(menu as HTMLElement);
    await userEvent.click(
      await screen.findByRole("menuitemradio", { name: "Dark" }),
    );
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Theme" })).toHaveTextContent(
        "Dark",
      ),
    );
    expect(screen.getByRole("button", { name: "Save changes" })).toBeDisabled();

    await chooseOption("Score format", /5 stars/);
    await userEvent.click(screen.getByRole("button", { name: "Save changes" }));
    await screen.findByText("Settings saved");
    expect(fake.writesTo("/me").at(-1)?.body).toEqual({
      preferences: { score_format: "point_5" },
    });
    expect(screen.getByRole("combobox", { name: "Theme" })).toHaveTextContent(
      "Dark",
    );
  });

  test("an empty display name can't be saved", async () => {
    const fake = settingsServer();
    renderApp("/settings");
    const name = await screen.findByLabelText("Display name", undefined, {
      timeout: 5000,
    });
    await userEvent.clear(name);
    expect(screen.getByText("Your name can't be empty.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save changes" })).toBeDisabled();
    expect(fake.writesTo("/me")).toEqual([]);
  });

  test("a session is revoked only after confirming, and this browser can't be", async () => {
    const fake = settingsServer({ sessions: [THIS_BROWSER, PHONE] });
    renderApp("/settings");
    await screen.findByText("Safari on iOS", undefined, { timeout: 5000 });
    expect(screen.getByText("This browser")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Revoke Firefox on Linux" }),
    ).not.toBeInTheDocument();

    await userEvent.click(
      screen.getByRole("button", { name: "Revoke Safari on iOS" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Revoke this session?",
    });
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Cancel" }),
    );
    expect(fake.writesTo("/sessions")).toEqual([]);

    await userEvent.click(
      screen.getByRole("button", { name: "Revoke Safari on iOS" }),
    );
    await userEvent.click(
      await screen.findByRole("button", { name: "Revoke session" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "Revoke Safari on iOS" }),
      ).not.toBeInTheDocument(),
    );
    expect(fake.writesTo("/sessions")).toEqual([
      { method: "DELETE", path: `/sessions/${PHONE.id}`, body: undefined },
    ]);
  });

  test("a new API token is shown once, and can't be read back after the dialog closes", async () => {
    const fake = settingsServer();
    renderApp("/settings");
    await userEvent.click(
      await screen.findByRole(
        "button",
        { name: "New token" },
        { timeout: 5000 },
      ),
    );
    const form = await screen.findByRole("dialog", { name: "New API token" });
    await userEvent.type(within(form).getByLabelText("Name"), "Home sync");
    await userEvent.click(
      within(form).getByRole("checkbox", { name: /^Write/ }),
    );
    await chooseOption("Expires", "Never");
    await userEvent.click(
      within(form).getByRole("button", { name: "Create token" }),
    );

    const shown = await screen.findByRole("dialog", {
      name: "Copy your token",
    });
    expect(within(shown).getByLabelText("Token")).toHaveValue(
      "stk_9f8e_secret-value-shown-once",
    );
    expect(within(shown).getByRole("alert")).toHaveTextContent(
      "can't be shown again",
    );
    expect(fake.writesTo("/me/api-tokens")).toEqual([
      {
        method: "POST",
        path: "/me/api-tokens",
        body: {
          name: "Home sync",
          scopes: ["read", "write"],
          expires_at: null,
        },
      },
    ]);

    await userEvent.click(within(shown).getByRole("button", { name: "Done" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    // The listing shows the token by its prefix, never its secret.
    expect(await screen.findByText("Home sync")).toBeInTheDocument();
    expect(
      screen.queryByDisplayValue("stk_9f8e_secret-value-shown-once"),
    ).not.toBeInTheDocument();
    expect(document.body.textContent?.includes("secret-value-shown-once")).toBe(
      false,
    );

    // Opening the dialog again starts a new token rather than showing the old.
    await userEvent.click(screen.getByRole("button", { name: "New token" }));
    expect(
      await screen.findByRole("dialog", { name: "New API token" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByDisplayValue("stk_9f8e_secret-value-shown-once"),
    ).not.toBeInTheDocument();
  });

  test("revoking a token asks first, then removes it", async () => {
    const fake = settingsServer({ tokens: [OLD_TOKEN] });
    renderApp("/settings");
    await userEvent.click(
      await screen.findByRole(
        "button",
        { name: "Revoke Old script" },
        { timeout: 5000 },
      ),
    );
    await userEvent.click(
      await screen.findByRole("button", { name: "Revoke token" }),
    );
    await waitFor(() =>
      expect(screen.queryByText("Old script")).not.toBeInTheDocument(),
    );
    expect(fake.writesTo("/me/api-tokens")).toEqual([
      {
        method: "DELETE",
        path: `/me/api-tokens/${OLD_TOKEN.id}`,
        body: undefined,
      },
    ]);
    expect(screen.getByText("No API tokens")).toBeInTheDocument();
  });

  test("notifications show each channel's address, or why there is none, and switch events", async () => {
    const fake = settingsServer({
      notifications: {
        channels: [
          { channel: "matrix", address: "@ada:example.org" },
          { channel: "email", no_address: "unverified" },
        ],
        events: { new_episode: false, import_completed: true },
      },
    });
    renderApp("/settings");
    const section = await screen.findByRole(
      "region",
      { name: "Notifications" },
      { timeout: 5000 },
    );
    expect(
      await within(section).findByText("@ada:example.org"),
    ).toBeInTheDocument();
    expect(section).toHaveTextContent(
      "Your sign-in provider hasn't verified your email address.",
    );
    // Nothing here takes an address.
    expect(within(section).queryByRole("textbox")).not.toBeInTheDocument();
    expect(
      within(section).getByRole("checkbox", { name: "An import finished" }),
    ).toBeChecked();

    const episodes = within(section).getByRole("checkbox", {
      name: "A new episode is out",
    });
    await userEvent.click(episodes);
    await waitFor(() => expect(episodes).toBeChecked());
    expect(fake.writesTo("/notification-settings")).toEqual([
      {
        method: "PATCH",
        path: "/notification-settings",
        body: { events: { new_episode: true } },
      },
    ]);
  });

  test("with no channel configured, notifications say so and offer nothing", async () => {
    settingsServer();
    renderApp("/settings");
    await screen.findByText("Notifications aren't set up", undefined, {
      timeout: 5000,
    });
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
  });

  test("the page has no serious accessibility violations", async () => {
    settingsServer({ sessions: [THIS_BROWSER, PHONE], tokens: [OLD_TOKEN] });
    const { container } = renderApp("/settings");
    await screen.findByText("Old script", undefined, { timeout: 5000 });
    await expectNoSeriousA11yViolations(container);
  });
});

describe("describeDevice", () => {
  test.each([
    [THIS_BROWSER.user_agent, "Firefox on Linux"],
    [PHONE.user_agent, "Safari on iOS"],
    [
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36 Edg/140.0",
      "Edge on Windows",
    ],
    ["curl/8.0", "curl/8.0"],
    [null, "Unknown device"],
  ])("%s reads as %s", (agent, expected) => {
    expect(describeDevice(agent)).toBe(expected);
  });
});
